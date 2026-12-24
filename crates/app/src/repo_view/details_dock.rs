//! The details dock: loads the selected commit and its file diff, and draws them.

use super::{no_shrink, RepositoryView};
use crate::details::{read_details, read_diff, DetailsState, DiffState};
use crate::diff_model::{DiffRow, RowKind, SplitRow};
use crate::diff_rows::{
    diff_note, diff_row, diff_width, split_row, split_width, SplitStyle, DIFF_GUTTER,
};
use crate::format::{absolute_time, relative_time};
use crate::settings::{DiffLayout, Dock};
use crate::syntax::Highlighted;
use crate::worktree_dialog::SelectedCommit;
use git_core::{ChangedFile, CommitDetails, CommitInfo, Oid};
use gpui::prelude::FluentBuilder;
use gpui::{
    div, px, uniform_list, AnyElement, ClipboardItem, Context, Div, FontWeight, InteractiveElement,
    IntoElement, ListHorizontalSizingBehavior, MouseButton, ParentElement, Pixels, Point,
    ScrollStrategy, SharedString, StatefulInteractiveElement, Styled, UniformListScrollHandle,
    Window,
};
use std::sync::Arc;
use ui::actions::{SelectFirst, SelectLast, SelectNext, SelectPrev};
use ui::metrics::{DOCK_HEADER, FONT_MONO, FS_BASE, FS_MD, FS_SM};
use ui::theme::{ActiveTheme, ThemeColors};
use ui::{
    menu, Avatar, Button, ButtonSize, CountPill, FileRow, IconName, MenuEntry, MenuItem, PrBadge,
    Scrollbar, SegmentItem, Segmented, SelectableText, Skeleton, Tooltip,
};

impl RepositoryView {
    /// Loads the details when the history selection moved to another commit,
    /// and clears them when nothing is selected.
    pub(super) fn sync_details(
        &mut self,
        selected: Option<Arc<CommitInfo>>,
        cx: &mut Context<Self>,
    ) {
        let worktree_selected = selected.as_ref().map(|commit| {
            let mut short = commit.id.to_string();
            short.truncate(7);
            SelectedCommit {
                oid: commit.id,
                short,
            }
        });
        self.worktrees.update(cx, |worktrees, cx| {
            worktrees.set_selected(worktree_selected, cx)
        });
        let Some(commit) = selected else {
            if self.details_oid.take().is_some() {
                self.details_generation = self.details_generation.wrapping_add(1);
                self.details = DetailsState::Empty;
                self.selected_file = None;
                self.diff_generation = self.diff_generation.wrapping_add(1);
                self.diff = DiffState::Empty;
                self.details_task = None;
                self.diff_task = None;
                cx.notify();
            }
            return;
        };
        if self.details_oid == Some(commit.id) {
            return;
        }
        self.start_details(commit.id, cx);
    }

    /// Reads one commit's details and changed files in the background.
    pub(super) fn start_details(&mut self, oid: Oid, cx: &mut Context<Self>) {
        self.details_oid = Some(oid);
        self.selected_file = None;
        self.diff_generation = self.diff_generation.wrapping_add(1);
        self.diff = DiffState::Empty;
        self.diff_task = None;
        self.details_task = None;
        self.details_generation = self.details_generation.wrapping_add(1);
        let generation = self.details_generation;
        self.details = DetailsState::Loading;
        self.schedule_selected_ci(cx);
        let git = match &self.git {
            Ok(git) => git.clone(),
            Err(error) => {
                self.details = DetailsState::Failed(error.to_string());
                cx.notify();
                return;
            }
        };
        let root = self.root.clone();
        #[cfg(test)]
        let reads = self.details_reads.clone();
        self.details_task = Some(cx.spawn(async move |this, cx| {
            let result = cx
                .background_executor()
                .spawn(async move {
                    #[cfg(test)]
                    reads.fetch_add(1, std::sync::atomic::Ordering::SeqCst);
                    read_details(git, &root, oid)
                })
                .await;
            this.update(cx, |view, cx| view.set_details(generation, result, cx))
                .ok();
        }));
        cx.notify();
    }

    fn set_details(
        &mut self,
        generation: u64,
        result: Result<crate::details::CommitDetailsData, String>,
        cx: &mut Context<Self>,
    ) {
        // A newer selection owns the pane now; this older answer is stale.
        if generation != self.details_generation {
            return;
        }
        match result {
            Ok(data) => {
                self.selected_file = (!data.files.is_empty()).then_some(0);
                self.details = DetailsState::Loaded(Box::new(data));
                self.start_diff(cx);
            }
            Err(error) => {
                log::warn!("could not read the commit details: {error}");
                self.details = DetailsState::Failed(error);
            }
        }
        cx.notify();
    }

    /// Selects one changed file and scrolls it into view.
    pub(super) fn select_file(&mut self, index: usize, cx: &mut Context<Self>) {
        let count = self.details.files().map(<[ChangedFile]>::len).unwrap_or(0);
        if index >= count || self.selected_file == Some(index) {
            return;
        }
        self.selected_file = Some(index);
        self.files_scroll
            .scroll_to_item(index, ScrollStrategy::Nearest);
        self.start_diff(cx);
        cx.notify();
    }

    /// Moves the file selection by `step`, clamped at the ends.
    fn step_file(&mut self, step: isize, cx: &mut Context<Self>) {
        let count = self.details.files().map(<[ChangedFile]>::len).unwrap_or(0);
        if count == 0 {
            return;
        }
        let current = self.selected_file.unwrap_or(0) as isize;
        let next = current.saturating_add(step).clamp(0, count as isize - 1) as usize;
        self.select_file(next, cx);
    }

    /// Focuses the file list, so its arrow keys work.
    fn focus_files(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        window.focus(&self.files_focus, cx);
    }

    /// Reads the selected file's diff in the background.
    fn start_diff(&mut self, cx: &mut Context<Self>) {
        self.diff_generation = self.diff_generation.wrapping_add(1);
        let generation = self.diff_generation;
        self.diff_scroll = UniformListScrollHandle::new();
        self.diff = DiffState::Loading;
        self.diff_task = None;
        let (Some(oid), Some(file)) = (
            self.details_oid,
            self.selected_file
                .and_then(|index| self.details.files().and_then(|files| files.get(index)))
                .cloned(),
        ) else {
            self.diff = DiffState::Empty;
            return;
        };
        let git = match &self.git {
            Ok(git) => git.clone(),
            Err(error) => {
                self.diff = DiffState::Failed(error.to_string());
                cx.notify();
                return;
            }
        };
        let key = (oid, file.path.clone());
        let cached = self.highlight_cache.get(&key).cloned();
        let settings = cx
            .try_global::<crate::AppSettings>()
            .map(|state| state.settings.clone())
            .unwrap_or_default();
        let diff_options = settings.diff_options();
        let word_highlight = settings.diff_word_highlight;
        let root = self.root.clone();
        #[cfg(test)]
        let reads = self.diff_reads.clone();
        self.diff_task = Some(cx.spawn(async move |this, cx| {
            let result = cx
                .background_executor()
                .spawn(async move {
                    #[cfg(test)]
                    reads.fetch_add(1, std::sync::atomic::Ordering::SeqCst);
                    read_diff(git, &root, oid, &file, cached, diff_options, word_highlight)
                })
                .await;
            this.update(cx, |view, cx| view.set_diff(generation, result, cx))
                .ok();
        }));
        cx.notify();
    }

    /// Keeps the syntax spans of a file, dropping the oldest entry past the
    /// cache's small cap.
    fn cache_highlight(&mut self, key: (Oid, String), spans: Arc<Highlighted>) {
        const LIMIT: usize = 64;
        if self.highlight_cache.len() >= LIMIT && !self.highlight_cache.contains_key(&key) {
            if let Some(oldest) = self.highlight_cache.keys().next().cloned() {
                self.highlight_cache.remove(&oldest);
            }
        }
        self.highlight_cache.insert(key, spans);
    }

    /// Switches the diff pane between unified and side-by-side and remembers
    /// the choice.
    pub(super) fn set_diff_layout(&mut self, layout: DiffLayout, cx: &mut Context<Self>) {
        if self.diff_layout == layout {
            return;
        }
        self.diff_layout = layout;
        self.diff_scroll = UniformListScrollHandle::new();
        crate::update_settings(cx, |settings| settings.diff_layout = layout);
        cx.notify();
    }

    fn set_diff(
        &mut self,
        generation: u64,
        result: Result<crate::details::DiffData, String>,
        cx: &mut Context<Self>,
    ) {
        // A newer file owns the pane now; this older answer is stale.
        if generation != self.diff_generation {
            return;
        }
        match result {
            Ok(data) => {
                if let (Some(oid), Some(file)) = (
                    self.details_oid,
                    self.selected_file
                        .and_then(|index| self.details.files().and_then(|files| files.get(index)))
                        .cloned(),
                ) {
                    self.cache_highlight((oid, file.path.clone()), data.highlight.clone());
                }
                self.diff = DiffState::Loaded(Arc::new(data));
            }
            Err(error) => {
                log::warn!("could not read the file diff: {error}");
                self.diff = DiffState::Failed(error);
            }
        }
        cx.notify();
    }

    pub(super) fn render_details(
        &mut self,
        size: f32,
        main_width: f32,
        cx: &mut Context<Self>,
    ) -> Div {
        let colors = cx.theme().colors;
        let mut panel = div().flex_none().flex().flex_col().bg(colors.bg);
        panel = match self.dock {
            Dock::Bottom => panel.w_full().h(px(size)).border_t_1(),
            Dock::Right => panel.h_full().w(px(size)).border_l_1(),
        };
        panel
            .border_color(colors.border)
            .child(self.render_details_header(cx))
            .child(self.render_details_body(size, main_width, colors, cx))
    }

    fn render_details_header(&mut self, cx: &mut Context<Self>) -> Div {
        let colors = cx.theme().colors;
        let short = self.history.read(cx).selected_short();
        let dock = self.dock;
        let view = cx.entity();
        let switch = Segmented::new("dock-switch")
            .small()
            .item(
                SegmentItem::icon(IconName::PanelR)
                    .id("dock-right")
                    .tooltip(ui::t!("repo.details.dock_right")),
            )
            .item(
                SegmentItem::icon(IconName::PanelB)
                    .id("dock-bottom")
                    .tooltip(ui::t!("repo.details.dock_bottom")),
            )
            .selected(if dock == Dock::Right { 0 } else { 1 })
            .on_select(move |index, _, cx| {
                let dock = if index == 0 {
                    Dock::Right
                } else {
                    Dock::Bottom
                };
                view.update(cx, |view, cx| view.set_dock(dock, cx));
            });

        div()
            .h(DOCK_HEADER)
            .flex_none()
            .pl(px(16.))
            .pr(px(8.))
            .flex()
            .items_center()
            .gap(px(8.))
            .bg(colors.bg)
            .border_b_1()
            .border_color(colors.border)
            .font_weight(FontWeight::SEMIBOLD)
            .child(ui::t!("repo.details.title"))
            .when_some(short, |this, hash| {
                this.child(
                    div()
                        .font_family(FONT_MONO)
                        .text_size(FS_SM)
                        .font_weight(FontWeight::NORMAL)
                        .text_color(colors.muted)
                        .child(hash),
                )
            })
            .child(div().flex_1())
            .child(no_shrink(switch))
    }

    fn render_details_body(
        &mut self,
        size: f32,
        main_width: f32,
        colors: ThemeColors,
        cx: &mut Context<Self>,
    ) -> Div {
        let diff_width = match self.dock {
            Dock::Bottom => (main_width - 560.).max(0.),
            Dock::Right => size,
        };
        match self.dock {
            Dock::Bottom => div()
                .flex_1()
                .min_h_0()
                .w_full()
                .flex()
                .child(
                    self.render_info_pane(colors, cx)
                        .w(px(310.))
                        .flex_none()
                        .h_full()
                        .border_r_1(),
                )
                .child(
                    self.render_files_pane(colors, cx)
                        .w(px(250.))
                        .flex_none()
                        .h_full()
                        .border_r_1(),
                )
                .child(
                    self.render_diff_pane(diff_width, colors, cx)
                        .flex_1()
                        .min_w_0()
                        .h_full(),
                ),
            Dock::Right => div()
                .flex_1()
                .min_h_0()
                .w_full()
                .flex()
                .flex_col()
                .child(
                    self.render_info_pane(colors, cx)
                        .h(px(230.))
                        .flex_none()
                        .w_full()
                        .border_b_1(),
                )
                .child(
                    self.render_files_pane(colors, cx)
                        .h(px(160.))
                        .flex_none()
                        .w_full()
                        .border_b_1(),
                )
                .child(
                    self.render_diff_pane(diff_width, colors, cx)
                        .flex_1()
                        .w_full(),
                ),
        }
    }

    /// The commit's message and metadata, scrolling when it is long.
    fn render_info_pane(&mut self, colors: ThemeColors, cx: &mut Context<Self>) -> Div {
        let content = self.render_info_content(colors, cx);
        let viewport = div()
            .id("details-info-scroll")
            .flex_1()
            .min_w_0()
            .min_h_0()
            .overflow_y_scroll()
            .track_scroll(&self.info_scroll)
            .child(content);
        div()
            .flex()
            .flex_col()
            .min_w_0()
            .min_h_0()
            .border_color(colors.border)
            .child(
                div()
                    .flex_1()
                    .min_h_0()
                    .flex()
                    .child(viewport)
                    .child(Scrollbar::vertical(
                        "details-info-bar",
                        self.info_scroll.clone(),
                    )),
            )
    }

    fn render_info_content(&self, colors: ThemeColors, cx: &mut Context<Self>) -> AnyElement {
        match &self.details {
            DetailsState::Empty => {
                muted_note(ui::t!("repo.details.select_commit"), colors).into_any_element()
            }
            DetailsState::Loading => div()
                .flex()
                .flex_col()
                .gap(px(10.))
                .px(px(18.))
                .py(px(16.))
                .child(Skeleton::new("details-skeleton-title", px(190.)))
                .child(Skeleton::new("details-skeleton-body", px(240.)))
                .child(Skeleton::new("details-skeleton-meta", px(150.)))
                .into_any_element(),
            DetailsState::Failed(message) => div()
                .flex()
                .flex_col()
                .gap(px(6.))
                .px(px(18.))
                .py(px(16.))
                .child(
                    div()
                        .font_weight(FontWeight::SEMIBOLD)
                        .child(ui::t!("repo.details.load_failed")),
                )
                .child(div().text_color(colors.error).child(SelectableText::new(
                    gpui::ElementId::Name("details-info-error".into()),
                    message.clone(),
                )))
                .into_any_element(),
            DetailsState::Loaded(data) => self.render_loaded_info(&data.details, cx),
        }
    }

    fn render_loaded_info(&self, details: &CommitDetails, cx: &mut Context<Self>) -> AnyElement {
        let colors = cx.theme().colors;
        let now = crate::format::unix_now();
        let mut column = div().flex().flex_col().px(px(18.)).py(px(16.)).child(
            div()
                .mb(px(8.))
                .text_size(FS_MD)
                .line_height(px(19.))
                .font_weight(FontWeight::BOLD)
                .child(details.summary.clone()),
        );
        if !details.body.is_empty() {
            column = column.child(
                div()
                    .mb(px(8.))
                    .text_size(FS_BASE)
                    .child(details.body.clone()),
            );
        }

        let author = div()
            .flex()
            .items_center()
            .gap(px(6.))
            .child(
                Avatar::new(details.author_email.clone(), px(20.))
                    .name(details.author_name.clone()),
            )
            .child(div().flex_1().min_w_0().truncate().child(format!(
                "{} <{}>",
                details.author_name, details.author_email
            )));
        let committer = div()
            .flex()
            .items_center()
            .gap(px(6.))
            .child(
                Avatar::new(details.committer_email.clone(), px(20.))
                    .name(details.committer_name.clone()),
            )
            .child(
                div()
                    .flex_1()
                    .min_w_0()
                    .truncate()
                    .child(details.committer_name.clone()),
            );
        let authored = div()
            .flex()
            .items_center()
            .gap(px(4.))
            .child(absolute_time(details.author_time))
            .child(div().text_color(colors.muted).child(format!(
                "({})",
                relative_time(now, details.author_time.max(0) as u64)
            )));
        let full_hash = details.id.to_string();
        let mut hash = full_hash.clone();
        hash.truncate(20);
        hash.push('…');
        let hash = div()
            .id("details-hash")
            .font_family(FONT_MONO)
            .text_size(FS_SM)
            .truncate()
            .tooltip(Tooltip::text(full_hash))
            .child(hash);

        let parents = if details.parents.is_empty() {
            div()
                .text_color(colors.muted)
                .child(ui::t!("repo.details.root_commit"))
        } else {
            let view = cx.entity();
            let mut row = div().flex().items_center().gap(px(6.));
            for (index, parent) in details.parents.iter().copied().enumerate() {
                let view = view.clone();
                row = row.child(
                    div()
                        .id(SharedString::from(format!("details-parent-{index}")))
                        .debug_selector(move || format!("details-parent-{index}"))
                        .font_family(FONT_MONO)
                        .text_size(FS_SM)
                        .text_color(colors.accent)
                        .cursor_pointer()
                        .hover(move |style| style.text_color(colors.accent_hover))
                        .child({
                            let mut hash = parent.to_string();
                            hash.truncate(7);
                            hash
                        })
                        .on_click(move |_, _, cx| {
                            view.update(cx, |view, cx| {
                                view.history.update(cx, |history, cx| {
                                    history.reveal_commit(parent, cx);
                                });
                            });
                        }),
                );
            }
            row
        };

        let tools = self.render_host_tools(details.id.to_string(), cx);
        let checks = self.render_checks(details.id, cx);
        column
            .child(
                div()
                    .flex()
                    .flex_col()
                    .gap(px(6.))
                    .text_size(FS_SM)
                    .child(meta_row(ui::t!("repo.details.author"), author, colors))
                    .child(meta_row(ui::t!("repo.details.authored"), authored, colors))
                    .child(meta_row(
                        ui::t!("repo.details.committer"),
                        committer,
                        colors,
                    ))
                    .child(meta_row(ui::t!("repo.details.hash"), hash, colors))
                    .child(meta_row(ui::t!("repo.details.parents"), parents, colors)),
            )
            .children(tools)
            .children(checks)
            .into_any_element()
    }

    /// "Open on <Service>" and "Copy link" for the commit, under its metadata;
    /// none when no remote points at a known host.
    fn render_host_tools(&self, sha: String, cx: &mut Context<Self>) -> Option<Div> {
        let links = self.host_links(cx);
        let link = links.first()?;
        let url = link.url(&forge::WebTarget::Commit(sha))?;
        let host = link.host().to_owned();
        let view = cx.entity();
        let copy_view = view.clone();
        let pr_view = view.clone();
        let copy_url = url.clone();
        // The pull request of the local branch that stands on this commit.
        let pr = self
            .details_oid
            .and_then(|oid| self.hosting.pr_branch_at(oid))
            .and_then(|branch| {
                self.hosting_view
                    .badge(branch)
                    .map(|badge| (branch.to_owned(), badge.clone()))
            });
        Some(
            div()
                .mt(px(10.))
                .flex()
                .items_center()
                .gap(px(8.))
                .child(
                    Button::new("details-open-on-host")
                        .size(ButtonSize::Small)
                        .icon(IconName::External)
                        .label(ui::t!(
                            "repo.details.open_on_host",
                            service = link.service_name()
                        ))
                        .on_click(move |_, window, cx| {
                            view.update(cx, |view, cx| view.open_on_host(&url, &host, window, cx));
                        }),
                )
                .child(
                    Button::new("details-copy-link")
                        .size(ButtonSize::Small)
                        .icon(IconName::Copy)
                        .label(ui::t!("repo.details.copy_link"))
                        .on_click(move |_, window, cx| {
                            copy_view.update(cx, |view, cx| {
                                view.copy_link(
                                    copy_url.clone(),
                                    ui::t!("repo.toast.copied_link"),
                                    window,
                                    cx,
                                )
                            });
                        }),
                )
                .children(pr.map(|(branch, badge)| {
                    PrBadge::new("details-pr", badge.state, badge.text.clone())
                        .review(badge.review)
                        .tooltip(badge.tooltip.clone())
                        .on_click(move |event, window, cx| {
                            pr_view.update(cx, |view, cx| {
                                view.open_pr_popover(&branch, event.position(), window, cx)
                            });
                        })
                })),
        )
    }

    /// Right-click on a changed file: its page, blame and permalink on the
    /// host (at the selected commit), and Copy path.
    fn open_file_menu(
        &mut self,
        index: usize,
        position: Point<Pixels>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let (Some((path, deleted)), Some(sha)) = (
            self.details
                .files()
                .and_then(|files| files.get(index))
                .map(|file| {
                    (
                        file.path.clone(),
                        file.kind == git_core::ChangeKind::Deleted,
                    )
                }),
            self.details.details().map(|details| details.id.to_string()),
        ) else {
            return;
        };
        let links = self.host_links(cx);
        let view = cx.entity();
        let mut entries: Vec<MenuEntry> = Vec::new();
        // A file deleted by the commit has no page at that commit: only Copy path.
        if let Some(link) = links.first().filter(|_| !deleted) {
            let file = forge::WebTarget::File {
                rev: sha.clone(),
                path: path.clone(),
            };
            let blame = forge::WebTarget::Blame {
                rev: sha,
                path: path.clone(),
            };
            let service = link.service_name();
            let open = |label: SharedString, url: String| {
                let (view, host) = (view.clone(), link.host().to_owned());
                MenuEntry::Item(MenuItem::new(label).icon(IconName::External).action(
                    move |window, cx| {
                        view.update(cx, |view, cx| view.open_on_host(&url, &host, window, cx));
                    },
                ))
            };
            if let Some(url) = link.url(&file) {
                entries.push(open(
                    ui::t!("repo.details.open_file_on_host", service = service),
                    url.clone(),
                ));
                // The URL is pinned to the commit's hash, so it is a permalink.
                let permalink_view = view.clone();
                let permalink = MenuItem::new(ui::t!("repo.details.copy_permalink"))
                    .icon(IconName::Link)
                    .action(move |window, cx| {
                        permalink_view.update(cx, |view, cx| {
                            view.copy_link(
                                url.clone(),
                                ui::t!("repo.toast.copied_permalink"),
                                window,
                                cx,
                            )
                        });
                    });
                if let Some(blame_url) = link.url(&blame) {
                    entries.push(open(
                        ui::t!("repo.details.open_blame_on_host", service = service),
                        blame_url,
                    ));
                }
                entries.push(MenuEntry::Item(permalink));
                entries.push(MenuEntry::Separator);
            }
        }
        entries.push(MenuEntry::Item(
            MenuItem::new(ui::t!("repo.details.copy_path"))
                .icon(IconName::Copy)
                .action(move |_, cx| {
                    cx.write_to_clipboard(ClipboardItem::new_string(path.clone()));
                }),
        ));
        menu::open_context_menu(position, entries, window, cx);
    }

    /// The changed-file header and rows.
    fn render_files_pane(&mut self, colors: ThemeColors, cx: &mut Context<Self>) -> Div {
        let count = self.details.files().map(<[ChangedFile]>::len);
        let is_merge = self
            .details
            .details()
            .is_some_and(|details| details.parents.len() > 1);
        let mut header = div()
            .h(px(34.))
            .flex_none()
            .pl(px(16.))
            .pr(px(8.))
            .flex()
            .items_center()
            .gap(px(8.))
            .border_b_1()
            .border_color(colors.border)
            .text_size(FS_SM)
            .text_color(colors.muted)
            .child(
                div()
                    .font_weight(FontWeight::BOLD)
                    .text_color(colors.text)
                    .child(ui::t!("repo.details.changed_files")),
            );
        if let Some(count) = count {
            header = header.child(CountPill::new(count.to_string()));
        }
        header = header.child(div().flex_1());
        if is_merge {
            header = header.child(
                div()
                    .id("details-vs-parent")
                    .tooltip(Tooltip::text(ui::t!("repo.details.vs_parent_tip")))
                    .child(ui::t!("repo.details.vs_parent")),
            );
        }

        let body = self.render_files_body(colors, cx);
        div()
            .flex()
            .flex_col()
            .min_w_0()
            .min_h_0()
            .border_color(colors.border)
            .child(header)
            .child(body)
    }

    fn render_files_body(&mut self, colors: ThemeColors, cx: &mut Context<Self>) -> Div {
        let Some(files) = self.details.files() else {
            return match &self.details {
                DetailsState::Loading => {
                    div()
                        .flex()
                        .flex_col()
                        .gap(px(6.))
                        .p(px(8.))
                        .children((0..4).map(|index| {
                            Skeleton::new(
                                SharedString::from(format!("details-files-skeleton-{index}")),
                                px(180.),
                            )
                        }))
                }
                DetailsState::Failed(message) => {
                    div()
                        .p(px(12.))
                        .text_color(colors.error)
                        .child(SelectableText::new(
                            gpui::ElementId::Name("details-files-error".into()),
                            message.clone(),
                        ))
                }
                _ => muted_note(ui::t!("repo.details.no_files"), colors),
            };
        };
        if files.is_empty() {
            return muted_note(ui::t!("repo.details.no_files"), colors);
        }

        let rows = uniform_list(
            "details-files-rows",
            files.len(),
            cx.processor(|view, range, _, cx| view.render_file_rows(range, cx)),
        )
        .track_scroll(&self.files_scroll)
        .flex_1()
        .min_h_0()
        .w_full();
        let list = div()
            .id("details-files-list")
            .debug_selector(|| "details-files-list".to_owned())
            .flex_1()
            .min_w_0()
            .min_h_0()
            .flex()
            .flex_col()
            .track_focus(&self.files_focus)
            .key_context("details-files")
            .on_mouse_down(
                MouseButton::Left,
                cx.listener(|view, _, window, cx| view.focus_files(window, cx)),
            )
            .on_action(cx.listener(|view, _: &SelectNext, _, cx| view.step_file(1, cx)))
            .on_action(cx.listener(|view, _: &SelectPrev, _, cx| view.step_file(-1, cx)))
            .on_action(cx.listener(|view, _: &SelectFirst, _, cx| view.step_file(isize::MIN, cx)))
            .on_action(cx.listener(|view, _: &SelectLast, _, cx| view.step_file(isize::MAX, cx)))
            .child(rows);
        div()
            .flex_1()
            .min_h_0()
            .flex()
            .child(list)
            .child(Scrollbar::uniform(
                "details-files-bar",
                self.files_scroll.clone(),
            ))
    }

    /// The changed-file rows in `range`, for the virtualised list.
    fn render_file_rows(
        &mut self,
        range: std::ops::Range<usize>,
        cx: &mut Context<Self>,
    ) -> Vec<Div> {
        let Some(files) = self.details.files() else {
            return Vec::new();
        };
        let view = cx.entity();
        let selected = self.selected_file;
        files
            .iter()
            .enumerate()
            .skip(range.start)
            .take(range.len())
            .map(|(index, file)| {
                let view = view.clone();
                let menu_view = view.clone();
                // A uniform_list does not stretch its items: the full-width
                // wrapper holds the row and its side margins.
                div()
                    .w_full()
                    .debug_selector(move || format!("details-file-{index}"))
                    .on_mouse_down(MouseButton::Right, move |event, window, cx| {
                        menu_view.update(cx, |view, cx| {
                            view.select_file(index, cx);
                            view.open_file_menu(index, event.position, window, cx);
                        });
                        // Keep the menu that just took focus.
                        window.prevent_default();
                    })
                    .child(
                        FileRow::new(
                            SharedString::from(format!("details-file-{index}")),
                            file.kind.letter(),
                            file.path.clone(),
                        )
                        .added(file.added)
                        .deleted(file.deleted)
                        .selected(selected == Some(index))
                        .on_click(move |_, _, cx| {
                            view.update(cx, |view, cx| view.select_file(index, cx));
                        }),
                    )
            })
            .collect()
    }

    /// The diff toolbar and the selected file's unified diff.
    fn render_diff_pane(&mut self, width: f32, colors: ThemeColors, cx: &mut Context<Self>) -> Div {
        let path = self
            .selected_file
            .and_then(|index| self.details.files().and_then(|files| files.get(index)))
            .map(|file| match &file.old_path {
                Some(old) => format!("{} ← {old}", file.path),
                None => file.path.clone(),
            });
        let mut toolbar = div()
            .id("details-diff-toolbar")
            .h(px(34.))
            .flex_none()
            .pl(px(16.))
            .pr(px(8.))
            .flex()
            .items_center()
            .gap(px(8.))
            .border_b_1()
            .border_color(colors.border);
        if let Some(path) = path {
            toolbar = toolbar.child(
                div()
                    .flex_1()
                    .min_w_0()
                    .truncate()
                    .font_family(FONT_MONO)
                    .text_size(FS_SM)
                    .text_color(colors.text)
                    .child(path),
            );
        } else {
            toolbar = toolbar.child(div().flex_1());
        }

        let layout = self.diff_layout;
        let view = cx.entity();
        let switch = Segmented::new("diff-layout")
            .small()
            .item(
                SegmentItem::new(ui::t!("repo.diff.unified"))
                    .with_icon(IconName::Unified)
                    .id("diff-unified"),
            )
            .item(
                SegmentItem::new(ui::t!("repo.diff.side_by_side"))
                    .with_icon(IconName::Split)
                    .id("diff-split"),
            )
            .selected(if layout == DiffLayout::Split { 1 } else { 0 })
            .on_select(move |index, _, cx| {
                let layout = if index == 1 {
                    DiffLayout::Split
                } else {
                    DiffLayout::Unified
                };
                view.update(cx, |view, cx| view.set_diff_layout(layout, cx));
            });
        toolbar = toolbar.child(no_shrink(switch));

        let body = match &self.diff {
            DiffState::Empty => diff_note(ui::t!("repo.diff.select_file"), colors),
            DiffState::Loading => div()
                .flex_1()
                .min_h_0()
                .flex()
                .flex_col()
                .gap(px(10.))
                .p(px(12.))
                .child(Skeleton::new("diff-skeleton-1", px(320.)))
                .child(Skeleton::new("diff-skeleton-2", px(260.)))
                .child(Skeleton::new("diff-skeleton-3", px(290.))),
            DiffState::Failed(message) if message.contains("too large") => {
                diff_note(ui::t!("repo.diff.too_large"), colors)
            }
            DiffState::Failed(message) => div()
                .flex_1()
                .min_h_0()
                .p(px(12.))
                .text_color(colors.error)
                .child(SelectableText::new(
                    gpui::ElementId::Name("details-diff-error".into()),
                    message.clone(),
                )),
            DiffState::Loaded(data) => {
                if data.diff.binary {
                    diff_note(ui::t!("repo.diff.binary"), colors)
                } else if data.rows.is_empty() {
                    diff_note(ui::t!("repo.diff.no_changes"), colors)
                } else {
                    let data = data.clone();
                    let list = if layout == DiffLayout::Split {
                        let row_width = split_width(width);
                        uniform_list(
                            "details-diff",
                            data.split_rows.len(),
                            cx.processor(move |view, range, window, cx| {
                                view.render_split_rows(
                                    &data.split_rows,
                                    &data.highlight,
                                    range,
                                    row_width,
                                    window,
                                    cx,
                                )
                            }),
                        )
                        .with_horizontal_sizing_behavior(
                            ListHorizontalSizingBehavior::Unconstrained,
                        )
                        .track_scroll(&self.diff_scroll)
                        .flex_1()
                        .min_h_0()
                        .w_full()
                        .into_any_element()
                    } else {
                        let row_width = diff_width(self.mono_cell, data.columns, width);
                        uniform_list(
                            "details-diff",
                            data.rows.len(),
                            cx.processor(move |view, range, window, cx| {
                                view.render_diff_rows(
                                    &data.rows,
                                    &data.highlight,
                                    range,
                                    row_width,
                                    window,
                                    cx,
                                )
                            }),
                        )
                        .with_horizontal_sizing_behavior(
                            ListHorizontalSizingBehavior::Unconstrained,
                        )
                        .track_scroll(&self.diff_scroll)
                        .flex_1()
                        .min_h_0()
                        .w_full()
                        .into_any_element()
                    };
                    div()
                        .flex_1()
                        .min_h_0()
                        .flex()
                        .child(list)
                        .child(Scrollbar::uniform(
                            "details-diff-bar",
                            self.diff_scroll.clone(),
                        ))
                }
            }
        };

        div()
            .flex()
            .flex_col()
            .min_w_0()
            .min_h_0()
            .text_size(cx.theme().mono_font_size)
            .child(toolbar)
            .child(body)
    }

    fn render_diff_rows(
        &mut self,
        rows: &[DiffRow],
        highlight: &Highlighted,
        range: std::ops::Range<usize>,
        width: Pixels,
        _window: &mut Window,
        cx: &mut Context<Self>,
    ) -> Vec<AnyElement> {
        let colors = cx.theme().colors;
        let show_numbers = cx
            .try_global::<crate::AppSettings>()
            .map(|state| state.settings.diff_line_numbers)
            .unwrap_or(true);
        range
            .filter_map(|index| {
                rows.get(index).map(|row| {
                    let (old_spans, new_spans) = match row.kind {
                        RowKind::Removed => (highlight.spans(true, row.old_line), &[][..]),
                        RowKind::Added => (&[][..], highlight.spans(false, row.new_line)),
                        _ => {
                            let spans = if row.old_line.is_some() {
                                highlight.spans(true, row.old_line)
                            } else {
                                highlight.spans(false, row.new_line)
                            };
                            (spans, &[][..])
                        }
                    };
                    diff_row(
                        row,
                        index,
                        width,
                        colors,
                        old_spans,
                        new_spans,
                        show_numbers,
                    )
                })
            })
            .collect()
    }

    fn render_split_rows(
        &mut self,
        rows: &[SplitRow],
        highlight: &Highlighted,
        range: std::ops::Range<usize>,
        width: Pixels,
        _window: &mut Window,
        cx: &mut Context<Self>,
    ) -> Vec<AnyElement> {
        let colors = cx.theme().colors;
        let show_numbers = cx
            .try_global::<crate::AppSettings>()
            .map(|state| state.settings.diff_line_numbers)
            .unwrap_or(true);
        let gutters = if show_numbers { 2. * DIFF_GUTTER } else { 0. };
        let half = px(((f32::from(width) - gutters) / 2.).max(0.));
        let style = SplitStyle {
            width,
            half,
            colors,
            show_numbers,
            id_prefix: "split-row",
            debug_selector: true,
            missing: gpui::pattern_slash(colors.active, 1., 5.),
            highlight,
        };
        range
            .filter_map(|index| rows.get(index).map(|row| split_row(row, index, &style)))
            .collect()
    }
}

/// The text "Copy › Full message" puts on the clipboard: the raw commit message
/// (`%B`), not `summary + body`, since `%s` joins a wrapped first paragraph.
pub(super) fn full_message_text(details: &CommitDetails) -> String {
    details.message.clone()
}

/// A muted one-line note, for an empty pane or a cleared selection.
fn muted_note(label: SharedString, colors: ThemeColors) -> Div {
    div()
        .flex()
        .items_center()
        .justify_center()
        .p(px(16.))
        .text_size(FS_SM)
        .text_color(colors.muted)
        .child(label)
}

/// One label/value row of the details metadata grid.
fn meta_row(label: SharedString, value: impl IntoElement, colors: ThemeColors) -> Div {
    div()
        .flex()
        .items_center()
        .gap(px(12.))
        .child(
            div()
                .w(px(74.))
                .flex_none()
                .text_color(colors.muted)
                .child(label),
        )
        .child(div().flex_1().min_w_0().child(value))
}
