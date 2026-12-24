//! The labelled field of the app's form dialogs.

use gpui::prelude::FluentBuilder;
use gpui::{div, px, IntoElement, ParentElement, SharedString, Styled};
use ui::metrics::FS_SM;
use ui::theme::ThemeColors;
use ui::{Icon, IconName};

/// A labelled field: label (with the required star), the control, then the
/// error line, or the help text while there is no error.
pub(crate) fn field_shell(
    label: SharedString,
    required: bool,
    control: Option<impl IntoElement>,
    error: Option<SharedString>,
    help: Option<SharedString>,
    colors: ThemeColors,
) -> gpui::Div {
    let mut field = div().flex().flex_col().gap(px(4.)).child(
        div()
            .flex()
            .items_center()
            .gap(px(2.))
            .text_size(FS_SM)
            .text_color(colors.muted)
            .child(label)
            .when(required, |label| {
                label.child(div().text_size(FS_SM).text_color(colors.error).child("*"))
            }),
    );
    field = field.children(control);
    if let Some(error) = error {
        field.child(
            div()
                .flex()
                .items_center()
                .gap(px(4.))
                .text_size(FS_SM)
                .text_color(colors.error)
                .child(Icon::new(IconName::Err).size(px(12.)).color(colors.error))
                .child(error),
        )
    } else if let Some(help) = help {
        field.child(div().text_size(FS_SM).text_color(colors.muted).child(help))
    } else {
        field
    }
}
