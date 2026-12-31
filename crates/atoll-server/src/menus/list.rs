//! The list of a part in a player's window. Its rows come from the control
//! plane, so the window opens with a sentence and fills when they are here.
//! Nothing is kept for a player without such a window.
use anyhow::{Context, Result};
use atoll_content::{ContentId, ItemRegistry};
use atoll_control::{ListRequest, ListRow, ListView, RowClick};
use atoll_pumpkin::{
    EMIT_PERMISSION, MenuError, MenuEvent, MenuEventKind, MenuStack, MenuView, Menus,
    OPEN_PERMISSION,
};
use atoll_types::{PlayerId, Timestamp};
use serde_json::{Value as Json, json};

use super::{NEXT, NOT_ALLOWED, PREVIOUS, State, UNAVAILABLE, add_paging};
use crate::network::{Ended, Reply};

/// Rows on one page. The last line of a full window is free for the arrows.
const PAGE: usize = 45;
/// Longest line under a name, in characters. The client breaks none itself.
const WIDTH: usize = 50;
/// Stands for a picture that this version of Minecraft does not have.
const PAPER: &str = "minecraft:paper";

pub(super) struct Shown {
    /// The menu that shows this list. A command needs none.
    pub(super) menu: Option<ContentId>,
    list: String,
    locale: String,
    /// Missing until the first answer.
    answer: Option<ListView>,
    page: usize,
    revision: u64,
    /// The request under way: rows, or a click on one of them.
    waits: Option<u64>,
}

/// The title until the rows are here, in the languages of the arrows.
fn waiting(locale: &str) -> &'static str {
    let mut tags = locale.split('-');
    let language = tags.next().unwrap_or_default();
    match language {
        "cs" => "Okamžik…",
        "da" => "Et øjeblik…",
        "de" => "Einen Moment…",
        "es" | "it" => "Un momento…",
        "fr" => "Un instant…",
        "ja" => "少々お待ちください…",
        "ko" => "잠시만 기다려 주세요…",
        "nl" => "Een moment…",
        "pl" => "Chwileczkę…",
        "pt" => "Um momento…",
        "ru" => "Минутку…",
        "sv" => "Ett ögonblick…",
        "tr" => "Bir dakika…",
        "uk" => "Хвилинку…",
        "zh" if tags.any(|tag| matches!(tag, "Hant" | "TW" | "HK" | "MO")) => "請稍候…",
        "zh" => "请稍候…",
        _ => "One moment…",
    }
}

/// Break a sentence between words.
fn lines(text: &str) -> Vec<String> {
    let mut lines = vec![String::new()];
    for word in text.split_whitespace() {
        let last = lines.last().map_or(0, |line| line.chars().count());
        if last > 0 && last + 1 + word.chars().count() > WIDTH {
            lines.push(String::new());
        }
        if let Some(line) = lines.last_mut() {
            if !line.is_empty() {
                line.push(' ');
            }
            line.push_str(word);
        }
    }
    lines
}

fn text(text: &str, color: &str) -> Json {
    json!({"text": text, "italic": false, "color": color})
}

/// What the pictures are drawn with: the items of the release, and whether
/// the player sees their models.
#[derive(Clone, Copy, Default)]
struct Icons<'a> {
    items: Option<&'a ItemRegistry>,
    pack: bool,
}

impl Icons<'_> {
    /// Item and model of a picture. An item that is no longer in the release
    /// shows as paper, as in every other menu, and so does a name that
    /// Minecraft does not have. It would cost the player the whole window.
    fn of(self, picture: &str, locale: &str) -> (String, Option<String>) {
        let Ok(id) = picture.parse::<ContentId>() else {
            let known = Some(picture).filter(|name| atoll_pumpkin::game_kit_item(name));
            return (known.unwrap_or(PAPER).to_owned(), None);
        };
        let stack = self.items.and_then(|items| items.stack(id, 1, locale).ok());
        let model = stack.as_ref().filter(|_| self.pack);
        let model = model.and_then(|stack| stack.item_model.as_ref());
        (
            stack
                .as_ref()
                .map_or_else(|| PAPER.into(), |s| s.material.to_string()),
            model.map(ToString::to_string),
        )
    }
}

fn stack(index: usize, row: &ListRow, icon: (String, Option<String>)) -> Option<MenuStack> {
    let index = u8::try_from(index).ok()?;
    let lines = row.lines.iter().flat_map(|line| lines(line));
    let (item, model) = icon;
    Some(MenuStack {
        index,
        item,
        model,
        count: 1,
        name: text(&row.name, "white"),
        lines: lines.map(|line| text(&line, "gray")).collect(),
        // Every row can be read on a client that shows only buttons.
        action: Some(index.into()),
    })
}

impl Shown {
    fn pages(&self) -> usize {
        let rows = self.answer.as_ref().map_or(0, |answer| answer.rows.len());
        rows.div_ceil(PAGE).max(1)
    }

    fn view(&self, icons: Icons<'_>) -> MenuView {
        let Some(answer) = &self.answer else {
            return MenuView {
                title: json!({"text": waiting(&self.locale)}),
                rows: 1,
                list: true,
                slots: Vec::new(),
            };
        };
        let rows = answer.rows.iter().skip(self.page * PAGE).take(PAGE);
        let mut slots: Vec<_> = rows
            .enumerate()
            .filter_map(|(index, row)| stack(index, row, icons.of(&row.picture, &self.locale)))
            .collect();
        if let Some(note) = &answer.note {
            let mut note = lines(note).into_iter();
            slots = vec![MenuStack {
                index: 4,
                item: PAPER.into(),
                model: None,
                count: 1,
                name: text(&note.next().unwrap_or_default(), "white"),
                lines: note.map(|line| text(&line, "white")).collect(),
                action: None,
            }];
        }
        let mut view = MenuView {
            title: json!({"text": answer.title}),
            rows: u8::try_from(slots.len().div_ceil(9)).unwrap_or(5).max(1),
            list: true,
            slots,
        };
        add_paging(&mut view, self.page, self.pages(), &self.locale);
        view
    }
}

impl State {
    /// Show a list. Its rows are on their way when this returns. A list that
    /// opens from a window takes its place, unless the player closed it.
    pub(super) fn open_list(
        &mut self,
        menus: &Menus,
        player: PlayerId,
        menu: Option<ContentId>,
        list: String,
        locale: String,
        from_window: bool,
    ) -> Result<()> {
        let request = ListRequest {
            list: list.clone(),
            locale: locale.clone(),
            row: None,
        };
        let arrival = menus.arrival(player);
        let asked = self
            .network
            .list(player, arrival, self.release, menu, request);
        let Ok(sequence) = asked else {
            menus.tell(player, UNAVAILABLE);
            return asked.map(|_| ()).context("list not opened");
        };
        let mut shown = Shown {
            menu,
            list,
            locale,
            answer: None,
            page: 0,
            revision: 0,
            waits: Some(sequence),
        };
        let view = shown.view(Icons::default());
        let revision = if from_window {
            menus.update(player, &view)
        } else {
            menus.open(player, &view)
        };
        self.open.remove(&player);
        self.leave_list(player);
        match revision {
            Ok(revision) => {
                shown.revision = revision;
                self.lists.insert(player, shown);
                Ok(())
            }
            Err(MenuError::NotOpen) => Ok(()),
            Err(error) => Err(error.into()),
        }
    }

    /// Open the list behind a command that a player typed.
    pub(super) fn command(&mut self, menus: &Menus, player: PlayerId, name: &str) -> Result<()> {
        if !menus.allows(player, OPEN_PERMISSION) {
            menus.tell(player, NOT_ALLOWED);
            return Ok(());
        }
        let list = self
            .network
            .current(Timestamp::now())
            .and_then(|live| live.commands.get(name).cloned());
        let Some(list) = list else {
            menus.tell(player, UNAVAILABLE);
            return Ok(());
        };
        let locale = menus.viewer(player)?.locale.unwrap_or_else(|| "en".into());
        self.open_list(menus, player, None, list, locale, false)
    }

    /// Forget the list of a player who left it.
    pub(super) fn leave_list(&mut self, player: PlayerId) {
        self.lists.remove(&player);
    }

    /// Draw the current rows. A player who closed the window in the meantime
    /// does not get it back.
    fn draw_list(&mut self, menus: &Menus, player: PlayerId) -> Result<()> {
        let Some(shown) = self.lists.get_mut(&player) else {
            return Ok(());
        };
        let icons = Icons {
            items: self.items.as_ref(),
            pack: menus.sees_pack(player, self.release),
        };
        match menus.update(player, &shown.view(icons)) {
            Ok(revision) => shown.revision = revision,
            Err(MenuError::NotOpen) => self.leave_list(player),
            // Nothing would ever fill this window. Do not leave the player
            // in front of it.
            Err(error) => {
                menus.tell(player, UNAVAILABLE);
                self.leave_list(player);
                menus.close(player)?;
                return Err(error.into());
            }
        }
        Ok(())
    }

    pub(super) fn list_event(&mut self, menus: &Menus, event: MenuEvent) -> Result<()> {
        let player = event.player;
        let Some(shown) = self.lists.get_mut(&player) else {
            return Ok(());
        };
        if shown.revision != event.revision {
            return Ok(());
        }
        let index = match event.kind {
            MenuEventKind::Refused => return Ok(()),
            MenuEventKind::Closed => {
                self.leave_list(player);
                return Ok(());
            }
            MenuEventKind::Action(PREVIOUS) => {
                shown.page = shown.page.saturating_sub(1);
                return self.draw_list(menus, player);
            }
            MenuEventKind::Action(NEXT) => {
                shown.page = (shown.page + 1).min(shown.pages() - 1);
                return self.draw_list(menus, player);
            }
            MenuEventKind::Action(index) => usize::try_from(index)?,
        };
        let row = shown
            .answer
            .as_ref()
            .and_then(|answer| answer.rows.get(shown.page * PAGE + index))
            .context("row not shown at this revision")?;
        // One click at a time. The rows can look different after it.
        let (Some(word), None) = (&row.click, shown.waits) else {
            return Ok(());
        };
        if !menus.allows(player, EMIT_PERMISSION) {
            menus.tell(player, NOT_ALLOWED);
            return Ok(());
        }
        if menus.arrival(player) != event.arrival {
            return Ok(());
        }
        let row = RowClick {
            entry: row.entry,
            word: word.clone(),
        };
        self.ask_list(menus, player, Some(row))
    }

    /// Ask for the rows again, or hand over a click on one of them.
    fn ask_list(&mut self, menus: &Menus, player: PlayerId, row: Option<RowClick>) -> Result<()> {
        let Some(shown) = self.lists.get_mut(&player) else {
            return Ok(());
        };
        let request = ListRequest {
            list: shown.list.clone(),
            locale: shown.locale.clone(),
            row,
        };
        let arrival = menus.arrival(player);
        let asked = self
            .network
            .list(player, arrival, self.release, shown.menu, request);
        if asked.is_err() {
            menus.tell(player, UNAVAILABLE);
        }
        shown.waits = Some(asked?);
        Ok(())
    }

    /// Continue where a request of this player ended.
    pub(super) fn answered(&mut self, menus: &Menus, ended: Ended) -> Result<()> {
        let player = ended.player;
        if let Reply::Told(text) = ended.reply {
            menus.tell_visit(player, ended.arrival, text);
        }
        let Some(shown) = self.lists.get_mut(&player) else {
            return Ok(());
        };
        if shown.waits != Some(ended.sequence) {
            return Ok(());
        }
        shown.waits = None;
        match ended.reply {
            Reply::Told(_) => Ok(()),
            // The part has said what happened. Only the rows are old now.
            Reply::Taken => self.ask_list(menus, player, None),
            Reply::Rows(answer) => {
                // A sentence in the middle of a window is easy to overlook.
                if let Some(note) = &answer.note {
                    menus.tell_visit(player, ended.arrival, note);
                }
                shown.answer = Some(answer);
                shown.page = shown.page.min(shown.pages() - 1);
                self.draw_list(menus, player)
            }
            Reply::NoRows(text) => {
                menus.tell_visit(player, ended.arrival, text);
                if shown.answer.is_none() {
                    self.leave_list(player);
                    menus.close(player)?;
                }
                Ok(())
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn shown(answer: Option<ListView>) -> Shown {
        Shown {
            menu: None,
            list: "trail.list".into(),
            locale: "de-AT".into(),
            answer,
            page: 0,
            revision: 0,
            waits: None,
        }
    }

    #[test]
    fn a_list_shows_a_sentence_until_its_rows_fill_pages() {
        let view = shown(None).view(Icons::default());
        assert_eq!(view.title, json!({"text": "Einen Moment…"}));
        assert!(view.list && view.slots.is_empty());

        let row = |number: usize| ListRow {
            entry: ContentId::generate(),
            picture: "minecraft:compass".into(),
            name: format!("Quest {number}"),
            lines: vec!["2 of 3".into()],
            click: None,
        };
        let mut list = shown(Some(ListView {
            title: "Quests".into(),
            note: None,
            rows: (0..50).map(row).collect(),
        }));
        let actions = |view: &MenuView| -> Vec<_> {
            let slots = view.slots.iter().skip(5);
            slots.filter_map(|slot| slot.action).collect()
        };
        let view = list.view(Icons::default());
        assert_eq!((view.rows, view.slots.len()), (6, 46));
        assert_eq!(actions(&view).last(), Some(&NEXT));
        assert_eq!(view.slots[0].lines, [text("2 of 3", "gray")]);
        list.page = 1;
        let view = list.view(Icons::default());
        assert_eq!(view.slots[0].name, text("Quest 45", "white"));
        assert_eq!((view.rows, actions(&view)), (1, vec![PREVIOUS]));
    }

    #[test]
    fn a_picture_that_minecraft_does_not_have_becomes_paper() {
        let row = |picture: &str| ListRow {
            entry: ContentId::generate(),
            picture: picture.into(),
            name: "First steps".into(),
            lines: Vec::new(),
            click: None,
        };
        let names = ["minecraft:compass", "minecraft:compas", "minecraft:air"];
        let view = shown(Some(ListView {
            title: "Quests".into(),
            note: None,
            rows: names.map(row).into(),
        }))
        .view(Icons::default());
        let items: Vec<_> = view.slots.iter().map(|slot| slot.item.as_str()).collect();
        assert_eq!(items, ["minecraft:compass", PAPER, PAPER]);
    }

    #[test]
    fn a_long_sentence_breaks_between_words() {
        let note = "There are no quests right now. Look in again later, or ask somebody.";
        let view = shown(Some(ListView {
            title: "Quests".into(),
            note: Some(note.into()),
            rows: Vec::new(),
        }))
        .view(Icons::default());
        let [slot] = view.slots.as_slice() else {
            panic!("one sentence")
        };
        assert_eq!((slot.index, slot.action), (4, None));
        let below = slot.lines[0]["text"].as_str().unwrap();
        let first = slot.name["text"].as_str().unwrap();
        assert!(first.chars().count() <= WIDTH);
        assert_eq!(format!("{first} {below}"), note);
    }
}
