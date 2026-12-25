//! The suggestion list under the caret.

use quary_core::complete::{Suggestion, SuggestionKind};
use quary_core::object::ObjectKind;
use rune::{Align, Anim, Cx, El, Side, Transition, Tx, el};
use rune_kit::{PopupItem, PopupList};

use crate::state::AppState;
use crate::ui::Theme;
use crate::ui::icons::Icon;
use crate::workspace::TabAt;

use super::list::Shown;
use super::{QueryTab, choose, dismiss};

/// The key of the editor whose caret the list hangs from.
pub const EDITOR: &str = "sql";
const LIST: &str = "suggestions";
const CARET: &str = "suggestions-caret";

fn icon(kind: SuggestionKind) -> Icon {
    match kind {
        SuggestionKind::Schema => Icon::Schema,
        SuggestionKind::Object(kind) => Icon::of_kind(kind),
        SuggestionKind::Alias => Icon::Link,
        SuggestionKind::Column => Icon::Column,
        SuggestionKind::Function => Icon::Function,
        SuggestionKind::Join => Icon::ForeignKey,
        SuggestionKind::Keyword => Icon::Text,
    }
}

/// What VoiceOver calls a suggestion of `kind`.
pub fn kind_label(kind: SuggestionKind) -> &'static str {
    match kind {
        SuggestionKind::Schema => "schema",
        SuggestionKind::Object(kind) => match kind {
            ObjectKind::Table | ObjectKind::PartitionedTable => "table",
            ObjectKind::ForeignTable => "foreign table",
            ObjectKind::View => "view",
            ObjectKind::MaterializedView => "materialized view",
            ObjectKind::Function => "function",
            ObjectKind::Procedure => "procedure",
            ObjectKind::Sequence => "sequence",
            ObjectKind::Enum | ObjectKind::Composite | ObjectKind::Domain => "type",
            ObjectKind::Extension => "extension",
        },
        SuggestionKind::Alias => "alias",
        SuggestionKind::Column => "column",
        SuggestionKind::Function => "built-in function",
        SuggestionKind::Join => "join condition from a foreign key",
        SuggestionKind::Keyword => "keyword",
    }
}

fn item(index: usize, suggestion: &Suggestion, t: &Theme) -> PopupItem {
    PopupItem::new(index.to_string(), &suggestion.label)
        .description(suggestion.detail.as_deref().unwrap_or_default())
        .leading(icon(suggestion.kind).view(t).a11y_hidden())
}

/// The caret's rect in the window, while the editor shows the caret.
fn visible_caret(cx: &Cx<AppState>) -> Option<[f32; 4]> {
    let caret = cx.caret(EDITOR)?;
    let [left, top, width, height] = cx.window_layout(EDITOR)?;
    let middle = caret[1] + caret[3] / 2.0;
    let is_visible = (left..=left + width).contains(&caret[0]) && (top..=top + height).contains(&middle);
    is_visible.then_some(caret)
}

/// Hangs the open list of `q`, or what it says instead, from the editor's caret. It comes and goes
/// at once: Rune can panic when a scroll view fades out of a layout that shrank.
pub fn popup(q: &QueryTab, at: TabAt, cx: &mut Cx<AppState>, t: &Theme, layer: &mut Vec<El>) {
    q.suggest.is_drawn.set(false);
    let Some(shown) = q.suggest.shown(&q.sql) else {
        return;
    };
    let Some([x, y, width, height]) = visible_caret(cx) else {
        return;
    };
    q.suggest.is_drawn.set(true);
    let (items, active, message): (&[Suggestion], Option<usize>, &str) = match shown {
        Shown::Items(items, active) => (items, Some(active), ""),
        Shown::Message(message) => (&[], None, message),
    };
    let caret = el()
        .key(CARET)
        .absolute(x, y)
        .size(width.max(t.size.hairline), height)
        .a11y_hidden()
        .transition(Transition::none());
    layer.push(caret);
    PopupList::<AppState>::new(LIST, CARET)
        .side(Side::Bottom)
        .align(Align::Start)
        .width(t.size.suggestions)
        .max_height(t.size.suggestions_height)
        .label("Suggestions")
        .items(
            items
                .iter()
                .enumerate()
                .map(|(index, suggestion)| item(index, suggestion, t)),
        )
        .active(active)
        .empty_message(message)
        .non_blocking_dismiss(true)
        .on_outside_press(move |s: &mut AppState, _, _, tx: &mut Tx| {
            dismiss(s, at);
            tx.instant();
        })
        .on_choose(move |s: &mut AppState, id: &str, tx: &mut Tx| {
            if let Ok(index) = id.parse() {
                choose(s, at, index, tx);
            }
        })
        .build(&t.kit, layer);
    if let Some(list) = layer.pop() {
        layer.push(
            list.transition(Transition::none())
                .transition_motion(Anim::INSTANT, Anim::INSTANT),
        );
    }
}
