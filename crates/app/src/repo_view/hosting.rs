//! Pull requests and CI status: keeps the hosting state in step with the repository and draws it.

use std::sync::Arc;
use std::time::Duration;

use git_core::{Oid, RefKind};
use gpui::prelude::FluentBuilder;
use gpui::{
    div, px, App, AppContext, Context, Div, FontWeight, InteractiveElement, IntoElement,
    ParentElement, Pixels, Point, StatefulInteractiveElement, Styled, Window,
};
use ui::metrics::FS_SM;
use ui::theme::ActiveTheme;
use ui::{
    toast, Banner, BannerKind, Button, ButtonSize, CiGlyph, EmptyState, IconName, Skeleton, Tooltip,
};

use super::{ci_status_enabled, RepositoryView};
use crate::hosting_status::{
    self, CiEntry, ErrorEffect, HostingState, HostingView, PrPopover, PrTrigger, Request, Target,
};
use crate::network_ops::Job;
use crate::remote_accounts;

/* ----------------------- pull requests and CI status ---------------------- */

impl RepositoryView {
    /// Works out which remote speaks for the repository and which branches
    /// track it, then starts whatever requests the policy says are due.
    /// Cheap and non-blocking: the requests run on the background executor.
    pub(super) fn hosting_sync(&mut self, trigger: PrTrigger, cx: &mut Context<Self>) {
        let Some(extras) = self.sidebar_extras.as_ref() else {
            return;
        };
        let (accounts, remembered) = self.account_settings(cx);
        let account_refs = remote_accounts::account_refs(accounts);
        let (target, tracked, remote_tips) = {
            let history = self.history.read(cx);
            let refs = history.refs().unwrap_or(&[]);
            let target = hosting_status::primary_target(
                &account_refs,
                &extras.remote_targets,
                history.head(),
                refs,
                remembered,
            );
            let tracked = target
                .as_ref()
                .map(|t| hosting_status::tracked_branches(refs, &extras.remote_targets, t))
                .unwrap_or_default();
            let remote_tips = target
                .as_ref()
                .map(|t| hosting_status::primary_remote_tips(refs, &t.remote))
                .unwrap_or_default();
            (target, tracked, remote_tips)
        };
        if trigger.resets_health() {
            // The user asked again: a token rejected before may be new now.
            self.hosting.health.manual_retry();
        }
        self.hosting.retarget(target, tracked, remote_tips);
        let now = std::time::Instant::now();
        if self
            .hosting
            .wants_prs(trigger, now, crate::format::unix_now())
        {
            self.hosting_fetch_prs(cx);
        }
        self.hosting_fetch_ci(cx);
        self.publish_hosting(cx);
    }

    fn hosting_request(&self, target: &Target, cx: &App) -> Request {
        let store = match crate::accounts::cached_store(cx) {
            Some(Ok(store)) => Some(store),
            _ => None,
        };
        Request::new(self.hosting.client.clone(), target, store)
    }

    fn hosting_fetch_prs(&mut self, cx: &mut Context<Self>) {
        let Some(target) = self.hosting.target.clone() else {
            return;
        };
        let branches = self.hosting.pr_branches();
        self.hosting.begin_prs(std::time::Instant::now());
        let request = self.hosting_request(&target, cx);
        cx.spawn(async move |this, cx| {
            let result = cx
                .background_executor()
                .spawn(async move { request.pull_requests(&branches) })
                .await;
            this.update_in(cx, |view, window, cx| {
                view.finish_prs(target, result, window, cx)
            })
            .ok();
        })
        .detach();
    }

    fn finish_prs(
        &mut self,
        target: Target,
        result: Result<
            std::collections::HashMap<String, forge::api::PullRequest>,
            forge::api::ApiError,
        >,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        // The repository's primary remote changed while this was running.
        if self.hosting.target.as_ref() != Some(&target) {
            return;
        }
        let effect = self.hosting.finish_prs(result, crate::format::unix_now());
        if let Some(effect) = effect {
            log::debug!("pull requests of {}: {effect:?}", target.link.host());
            self.hosting_failed(&target, effect, window, cx);
        }
        self.hosting_fetch_ci(cx);
        self.publish_hosting(cx);
        self.ensure_ci_timer(window, cx);
    }

    /// Recomputes which commits the host is known to have, from the commits
    /// the history has loaded and the primary remote's remote-tracking tips.
    /// Pure memory work over the rows that are new since the last time.
    pub(super) fn refresh_reach(&mut self, cx: &mut Context<Self>) {
        if self.hosting.target.is_none() {
            return;
        }
        let history = self.history.read(cx);
        let generation = history.row_generation();
        if let Some(start) = self.hosting.reach_start(generation, history.loaded_len()) {
            self.hosting
                .extend_reach(generation, start, history.commits_from(start));
        }
    }

    /// Asks for the selected commit's checks once the selection has rested for
    /// 300 ms; a newer selection cancels the wait.
    pub(super) fn schedule_selected_ci(&mut self, cx: &mut Context<Self>) {
        if !ci_status_enabled(cx) {
            return;
        }
        self.ci_debounce = Some(cx.spawn(async move |this, cx| {
            cx.background_executor()
                .timer(Duration::from_millis(300))
                .await;
            this.update(cx, |view, cx| {
                view.ci_debounce = None;
                view.hosting_fetch_ci(cx);
            })
            .ok();
        }));
    }

    /// The history's visible rows changed: ask for their checks without
    /// waiting for the re-check timer.
    pub(super) fn set_visible_ci(&mut self, oids: Vec<Oid>, cx: &mut Context<Self>) {
        if self.ci_visible == oids {
            return;
        }
        self.ci_visible = oids;
        self.hosting_fetch_ci(cx);
    }

    /// Starts the 30 s re-check while a commit on screen has pending checks and
    /// the window is active. The loop ends itself when neither holds.
    pub(super) fn ensure_ci_timer(&mut self, window: &Window, cx: &mut Context<Self>) {
        if !self.active
            || !ci_status_enabled(cx)
            || self.ci_timer.is_some()
            || !window.is_window_active()
            || !self.hosting.has_pending_ci(
                self.details_oid,
                self.head_oid(cx),
                &self.ci_visible,
                true,
            )
        {
            return;
        }
        self.ci_timer = Some(cx.spawn(async move |this, cx| loop {
            // A second of slack: an answer is re-asked once it is 30 s old.
            cx.background_executor()
                .timer(hosting_status::CI_PENDING_REFETCH + Duration::from_secs(1))
                .await;
            let keep = this
                .update_in(cx, |view, window, cx| view.ci_timer_tick(window, cx))
                .unwrap_or(false);
            if !keep {
                break;
            }
        }));
    }

    /// One tick of the re-check; says whether the timer goes on.
    fn ci_timer_tick(&mut self, window: &Window, cx: &mut Context<Self>) -> bool {
        if !self.active || !ci_status_enabled(cx) {
            self.ci_timer = None;
            return false;
        }
        let pending = self.hosting.has_pending_ci(
            self.details_oid,
            self.head_oid(cx),
            &self.ci_visible,
            true,
        );
        if !window.is_window_active() || !pending {
            self.ci_timer = None;
            return false;
        }
        self.hosting_fetch_ci(cx);
        true
    }

    /// Asks for the checks of the commits that are due: the selected one,
    /// HEAD, the pull request tips and the rows visible on screen, when the
    /// host has them.
    pub(super) fn hosting_fetch_ci(&mut self, cx: &mut Context<Self>) {
        if !ci_status_enabled(cx) {
            return;
        }
        let Some(target) = self.hosting.target.clone() else {
            return;
        };
        self.refresh_reach(cx);
        // Keep the shared wanted set current even when nothing is due, so a
        // batch already running skips rows that scrolled away.
        let candidates =
            self.hosting
                .ci_candidates(self.details_oid, self.head_oid(cx), &self.ci_visible, true);
        {
            let mut wanted = self.ci_wanted.lock().unwrap_or_else(|e| e.into_inner());
            wanted.clear();
            wanted.extend(candidates.iter().map(Oid::to_string));
        }
        let due = self.hosting.ci_due(
            self.details_oid,
            self.head_oid(cx),
            &self.ci_visible,
            true,
            std::time::Instant::now(),
            crate::format::unix_now(),
        );
        if due.is_empty() {
            return;
        }
        let shas: Vec<String> = due.iter().map(Oid::to_string).collect();
        for sha in &shas {
            self.hosting.ci.mark_inflight(sha);
        }
        let request = self
            .hosting_request(&target, cx)
            .only_wanted(self.ci_wanted.clone());
        cx.spawn(async move |this, cx| {
            let asked = shas.clone();
            let answers = cx
                .background_executor()
                .spawn(async move { request.checks(&asked) })
                .await;
            this.update_in(cx, |view, window, cx| {
                view.finish_ci(target, shas, answers, window, cx)
            })
            .ok();
        })
        .detach();
        // The details pane shows its loading rows for the selected commit.
        cx.notify();
    }

    fn finish_ci(
        &mut self,
        target: Target,
        asked: Vec<String>,
        answers: Vec<(
            String,
            Result<forge::api::CommitChecks, forge::api::ApiError>,
        )>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if self.hosting.target.as_ref() != Some(&target) {
            return;
        }
        let now = std::time::Instant::now();
        let now_unix = crate::format::unix_now();
        // Commits the batch stopped before reaching were never asked.
        for sha in &asked {
            if !answers.iter().any(|(answered, _)| answered == sha) {
                self.hosting.ci.release(sha);
            }
        }
        let mut effect = None;
        for (sha, result) in answers {
            match &result {
                Ok(_) => self.hosting.health.succeeded(),
                Err(error) => effect = Some(self.hosting.record(error, now_unix)),
            }
            self.hosting.ci.store(&sha, result, now);
        }
        if let Some(effect) = effect {
            log::debug!("checks of {}: {effect:?}", target.link.host());
            self.hosting_failed(&target, effect, window, cx);
        }
        self.publish_hosting(cx);
        self.ensure_ci_timer(window, cx);
    }

    /// What a failure asks of the UI: a rejected token is announced once per
    /// session; every other kind is silent (the badges just stay or go).
    fn hosting_failed(
        &mut self,
        target: &Target,
        effect: ErrorEffect,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if effect != ErrorEffect::TokenRejected {
            return;
        }
        let Some(id) = target.account_id.clone() else {
            return;
        };
        if !hosting_status::session_rejections().first(&id) {
            return;
        }
        let (accounts, _) = self.account_settings(cx);
        let Some(label) = accounts
            .iter()
            .find(|a| a.id == id)
            .map(|a| a.label.clone())
        else {
            return;
        };
        let body = ui::ToastBody {
            lines: Vec::new(),
            action: Some(self.reconnect_action(id.clone(), cx)),
            ..Default::default()
        };
        toast::show_with(
            ui::ToastKind::Error,
            ui::t!(
                "network.toast.token_rejected",
                host = target.link.host(),
                label = label.as_str()
            ),
            Some(body),
            window,
            cx,
        );
    }

    /// Gives the history rows and the sidebar the current badges and dots.
    pub(super) fn publish_hosting(&mut self, cx: &mut Context<Self>) {
        let mut view = HostingView::from(&self.hosting);
        if !self.show_ci_status {
            view.ci.clear();
        }
        if view == *self.hosting_view {
            return;
        }
        let view = Arc::new(view);
        self.hosting_view = view.clone();
        self.history
            .update(cx, |history, cx| history.set_hosting(view, cx));
        cx.notify();
    }

    /// Opens the popover of the pull request on local branch `branch` and
    /// asks for its review state.
    pub(crate) fn open_pr_popover(
        &mut self,
        branch: &str,
        position: Point<Pixels>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let Some(pr) = self.hosting.pr_for_local(branch).cloned() else {
            return;
        };
        let Some(model) = self.popover_model_for(pr.number, None) else {
            return;
        };
        let weak = cx.weak_entity();
        let popover = cx.new(|_| PrPopover::new(model, weak));
        let layer = ui::overlay::open_popover(position, popover.clone().into(), window, cx);
        popover.update(cx, |popover, _| popover.set_layer(layer));
        self.pr_popover = Some(popover);

        let Some(target) = self.hosting.target.clone() else {
            return;
        };
        if self.hosting.review(pr.number).is_some()
            || !self.hosting.health.can_request(crate::format::unix_now())
        {
            return;
        }
        let number = pr.number;
        let request = self.hosting_request(&target, cx);
        cx.spawn(async move |this, cx| {
            let result = cx
                .background_executor()
                .spawn(async move { request.review(number) })
                .await;
            this.update_in(cx, |view, window, cx| {
                view.finish_review(target, number, result, window, cx)
            })
            .ok();
        })
        .detach();
    }

    /// The popover of pull request `number`; `review` overrides the cached
    /// review state (the answer that just arrived, or "none" after a failure).
    fn popover_model_for(
        &self,
        number: u64,
        review: Option<forge::api::ReviewState>,
    ) -> Option<hosting_status::PopoverModel> {
        let pr = self.hosting.pr_by_number(number)?;
        let checks = self
            .hosting
            .tip_of_pr(number)
            .and_then(|tip| self.hosting.ci.checks(&tip.to_string()));
        Some(hosting_status::popover_model(
            pr,
            review.or_else(|| self.hosting.review(number)),
            checks,
            &self.hosting.service_name(),
            crate::format::unix_now(),
        ))
    }

    fn finish_review(
        &mut self,
        target: Target,
        number: u64,
        result: Result<forge::api::ReviewState, forge::api::ApiError>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if self.hosting.target.as_ref() != Some(&target) {
            return;
        }
        let review = match result {
            Ok(review) => {
                self.hosting.set_review(number, review);
                self.hosting.health.succeeded();
                review
            }
            Err(error) => {
                let effect = self.hosting.record(&error, crate::format::unix_now());
                self.hosting_failed(&target, effect, window, cx);
                // Not cached: the next popover asks again. The popover stops
                // saying "loading".
                forge::api::ReviewState::None
            }
        };
        if let Some(popover) = self.pr_popover.clone() {
            if popover.read(cx).number() == number {
                if let Some(model) = self.popover_model_for(number, Some(review)) {
                    popover.update(cx, |popover, cx| popover.set_model(model, cx));
                }
            }
        }
        self.publish_hosting(cx);
    }

    /// "Open on <Service>" from the popover.
    pub(crate) fn open_hosting_url(
        &mut self,
        url: &str,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let host = self
            .hosting
            .target
            .as_ref()
            .map(|t| t.link.host().to_owned())
            .unwrap_or_default();
        self.open_on_host(url, &host, window, cx);
    }

    /// Checkout from the popover: fetch the pull request's head ref into a
    /// local branch, then check that branch out.
    pub(crate) fn checkout_pull_request(
        &mut self,
        number: u64,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let (Some(pr), Some(target)) = (
            self.hosting.pr_by_number(number).cloned(),
            self.hosting.target.clone(),
        ) else {
            return;
        };
        self.start_pr_checkout(&pr, target.remote, target.link.instance.kind, window, cx);
    }

    /// Fetches `pr`'s head ref from `remote` into a local branch (not forced)
    /// and checks it out; shared by the popover and the pull request panel.
    pub(super) fn start_pr_checkout(
        &mut self,
        pr: &forge::api::PullRequest,
        remote: String,
        kind: forge::ServiceKind,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        // `start_network_job` ignores a second job: say so instead.
        if self.network.is_some() {
            toast::show(ui::ToastKind::Warn, ui::t!("sidebar.prs.busy"), window, cx);
            return;
        }
        let locals: Vec<String> = self
            .history
            .read(cx)
            .refs()
            .unwrap_or(&[])
            .iter()
            .filter(|r| r.kind == RefKind::LocalBranch)
            .map(|r| r.name.clone())
            .collect();
        let branch = hosting_status::checkout_branch_name(pr, &locals);
        let Ok(refspec) = hosting_status::checkout_refspec(kind, pr.number, &branch) else {
            return;
        };
        let number = pr.number;
        // Only this user-initiated start asks; the checkout that follows the
        // fetch (`checkout_pr_branch`) does not.
        self.confirm_checkout(
            ui::t!("repo.checkout.switch_title", name = branch),
            ui::t!(
                "history.checkout_confirm.body_pr",
                number = number,
                name = branch
            ),
            ui::t!("history.checkout_confirm.confirm_checkout"),
            move |view, window, cx| {
                view.start_network_job(
                    Job::FetchPullRequest {
                        remote,
                        refspec,
                        branch,
                        number,
                    },
                    window,
                    cx,
                );
            },
            window,
            cx,
        );
    }

    /// The branch a pull request was fetched into becomes the current one.
    pub(super) fn checkout_pr_branch(
        &mut self,
        branch: String,
        number: u64,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let label = branch.clone();
        self.checkout_guarded(
            ui::t!("repo.checkout.switch_title", name = label).to_string(),
            move |repo| {
                repo.checkout_branch(&branch)?;
                Ok((
                    ui::ToastKind::Ok,
                    ui::t!(
                        "repo.hosting.toast.checked_out",
                        branch = branch,
                        number = number
                    )
                    .to_string(),
                ))
            },
            window,
            cx,
        );
    }

    /// "Try again" under the checks of the selected commit.
    fn retry_checks(&mut self, cx: &mut Context<Self>) {
        if !ci_status_enabled(cx) {
            return;
        }
        if let Some(oid) = self.details_oid {
            self.hosting.ci.forget(&oid.to_string());
        }
        self.hosting.health.manual_retry();
        self.hosting_fetch_ci(cx);
        self.publish_hosting(cx);
    }

    /// The checks of the commit in the details pane: the list, or its loading,
    /// empty and failed state. `None` when the repository has no service with
    /// an API, or nothing was asked yet.
    pub(super) fn render_checks(&self, oid: Oid, cx: &mut Context<Self>) -> Option<Div> {
        if !self.show_ci_status {
            return None;
        }
        let target = self.hosting.target.as_ref()?;
        if !self.hosting.health.badges_visible() {
            return None;
        }
        let colors = cx.theme().colors;
        let sha = oid.to_string();
        let service = target.link.service_name();
        let body = match self.hosting.ci.get(&sha) {
            None if self.hosting.ci.is_inflight(&sha) => div()
                .flex()
                .flex_col()
                .gap(px(10.))
                .children(
                    [60., 72., 48., 66.]
                        .into_iter()
                        .enumerate()
                        .map(|(i, width)| {
                            Skeleton::new(format!("checks-skeleton-{i}"), px(width * 2.5))
                        }),
                )
                .into_any_element(),
            // Not pushed, or never reached: nothing to show.
            None | Some(CiEntry::Absent { .. } | CiEntry::Offline { .. }) => return None,
            Some(CiEntry::Failed { message, .. }) => {
                let view = cx.entity();
                Banner::new(BannerKind::Error, ui::t!("repo.hosting.checks.error_title"))
                    .body(message.clone())
                    .action(
                        Button::new("checks-retry")
                            .size(ButtonSize::Small)
                            .icon(IconName::Sync)
                            .label(ui::t!("repo.hosting.checks.retry"))
                            .on_click(move |_, _, cx| {
                                view.update(cx, |view, cx| view.retry_checks(cx));
                            }),
                    )
                    .into_any_element()
            }
            Some(CiEntry::Loaded { checks, .. }) if checks.overall == forge::api::CiState::None => {
                EmptyState::new(ui::t!("repo.hosting.checks.none_title"))
                    .text(ui::t!("repo.hosting.checks.none_body", service = service))
                    .into_any_element()
            }
            Some(CiEntry::Loaded { checks, .. }) => {
                let header_glyph = hosting_status::ci_glyph(checks.overall);
                let title = ui::t!(
                    "repo.hosting.checks.title",
                    summary = hosting_status::checks_summary(checks)
                )
                .to_uppercase();
                let rows = checks.checks.iter().enumerate().map(|(index, check)| {
                    let glyph = hosting_status::ci_glyph(check.state);
                    let open = check.web_url.clone().map(|url| {
                        Button::ghost(format!("check-open-{index}"))
                            .size(ButtonSize::Small)
                            .icon_only(IconName::External)
                            .tooltip(ui::t!("repo.hosting.checks.open_on", service = service))
                            .on_click(move |_, _, cx| cx.open_url(&url))
                    });
                    div()
                        .flex()
                        .items_center()
                        .gap(px(8.))
                        .h(px(26.))
                        .px(px(8.))
                        .text_size(FS_SM)
                        .when(index > 0, |row| {
                            row.border_t_1().border_color(colors.border)
                        })
                        .child(match glyph {
                            Some(glyph) => CiGlyph::new(format!("check-glyph-{index}"), glyph)
                                .tooltip(hosting_status::ci_label(glyph))
                                .into_any_element(),
                            None => div().w(px(12.)).into_any_element(),
                        })
                        .child(
                            div()
                                .id(format!("check-name-{index}"))
                                .flex_1()
                                .min_w_0()
                                .truncate()
                                .tooltip(Tooltip::text(check.name.clone()))
                                .child(check.name.clone()),
                        )
                        .child(
                            div()
                                .text_color(colors.muted)
                                .child(hosting_status::format_duration(check.duration_secs)),
                        )
                        .child(div().w(px(24.)).children(open))
                });
                div()
                    .flex()
                    .flex_col()
                    .gap(px(6.))
                    .child(
                        div()
                            .flex()
                            .items_center()
                            .gap(px(8.))
                            .text_size(ui::metrics::FS_XS)
                            .font_weight(FontWeight::SEMIBOLD)
                            .text_color(colors.muted)
                            .children(
                                header_glyph.map(|glyph| CiGlyph::new("checks-header", glyph)),
                            )
                            .child(title),
                    )
                    .child(div().flex().flex_col().children(rows))
                    .into_any_element()
            }
        };
        Some(div().mt(px(14.)).child(body))
    }
}

impl From<&HostingState> for HostingView {
    fn from(state: &HostingState) -> Self {
        state.view()
    }
}
