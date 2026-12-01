//! Pure adapter for a single board export. All strings are untrusted source text.
use serde::Deserialize;
use serde_json::value::RawValue;
use std::collections::{BTreeMap, BTreeSet};

pub const MAX_BYTES: usize = 16 * 1024 * 1024;

#[derive(Debug, PartialEq, Eq)]
pub enum Error {
    TooLarge,
    InvalidSchema,
    EmptyId,
    DuplicateId,
    MissingParent,
    WrongBoard,
}

#[derive(Debug)]
pub struct Board<'a> {
    pub id: String,
    pub name: String,
    pub lists: Vec<List>,
    pub original: &'a [u8],
    pub ignored_actions: usize,
    pub orphan_comments: usize,
    pub malformed_comments: usize,
}

macro_rules! record {
    ($name:ident { $($(#[$attr:meta])* $field:ident : $ty:ty),* $(,)? }) => {
        #[derive(Debug, Deserialize)]
        #[serde(rename_all = "camelCase")]
        pub struct $name { $( $(#[$attr])* pub $field: $ty ),* }
    };
}

record!(List {
    id: String, name: String, pos: Option<f64>, #[serde(default)] closed: bool,
    #[serde(skip)] cards: Vec<Card>,
});
record!(Card {
    id: String, id_list: String, id_board: Option<String>, short_link: Option<String>,
    name: String, #[serde(default)] desc: String, pos: Option<f64>,
    #[serde(default)] closed: bool, due: Option<String>, due_complete: Option<bool>,
    #[serde(default)] labels: Vec<Label>, #[serde(default)] attachments: Vec<Attachment>,
    #[serde(skip)] checklists: Vec<Checklist>, #[serde(skip)] comments: Vec<Comment>,
});
record!(Label {id: String, name: String, color: Option<String>});
record!(Attachment {id: String, name: Option<String>, url: String});
record!(Checklist {id: String, id_card: String, name: String, pos: Option<f64>,
    #[serde(default)] check_items: Vec<Item>});
record!(Item {id: String, name: String, pos: Option<f64>, state: String});
record!(Author {id: Option<String>, full_name: Option<String>, username: Option<String>});
#[derive(Debug)]
pub struct Comment {
    pub id: String,
    pub date: Option<String>,
    pub author_id: Option<String>,
    pub author: Option<Author>,
    pub text: String,
}

#[derive(Deserialize)]
struct Input<'a> {
    id: String,
    name: String,
    lists: Vec<List>,
    cards: Vec<Card>,
    #[serde(default)]
    checklists: Vec<Checklist>,
    #[serde(default, borrow)]
    actions: Vec<&'a RawValue>,
}
#[derive(Deserialize)]
struct Kind {
    r#type: String,
}
#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct Action {
    id: String,
    date: Option<String>,
    id_member_creator: Option<String>,
    member_creator: Option<Author>,
    data: Data,
}
#[derive(Deserialize)]
struct Data {
    card: Ref,
    text: String,
}
#[derive(Deserialize)]
struct Ref {
    id: String,
}

fn unique<'a>(ids: impl Iterator<Item = &'a str>) -> Result<(), Error> {
    let mut seen = BTreeSet::new();
    for id in ids {
        if id.trim().is_empty() {
            return Err(Error::EmptyId);
        }
        if !seen.insert(id) {
            return Err(Error::DuplicateId);
        }
    }
    Ok(())
}

// Positioned entries first; IDs break ties, including between absent positions.
macro_rules! order {
    ($rows:expr) => {
        $rows.sort_by(|a, b| {
            match (a.pos, b.pos) {
                (Some(x), Some(y)) => x.partial_cmp(&y).unwrap_or(std::cmp::Ordering::Equal),
                (Some(_), None) => std::cmp::Ordering::Less,
                (None, Some(_)) => std::cmp::Ordering::Greater,
                _ => std::cmp::Ordering::Equal,
            }
            .then_with(|| a.id.cmp(&b.id))
        })
    };
}

/// Size is checked before deserialization. No partial board is returned on error.
pub fn normalize(bytes: &[u8]) -> Result<Board<'_>, Error> {
    if bytes.len() > MAX_BYTES {
        return Err(Error::TooLarge);
    }
    if bytes.iter().find(|b| !b.is_ascii_whitespace()) != Some(&b'{') {
        return Err(Error::InvalidSchema);
    }
    let input: Input = serde_json::from_slice(bytes).map_err(|_| Error::InvalidSchema)?;
    unique(std::iter::once(input.id.as_str()))?;
    unique(input.lists.iter().map(|r| r.id.as_str()))?;
    unique(input.cards.iter().map(|r| r.id.as_str()))?;
    unique(input.checklists.iter().map(|r| r.id.as_str()))?;
    let mut lists: BTreeMap<_, _> = input.lists.into_iter().map(|r| (r.id.clone(), r)).collect();
    let mut cards: BTreeMap<_, _> = input.cards.into_iter().map(|r| (r.id.clone(), r)).collect();
    for mut checklist in input.checklists {
        unique(checklist.check_items.iter().map(|r| r.id.as_str()))?;
        order!(checklist.check_items);
        cards
            .get_mut(&checklist.id_card)
            .ok_or(Error::MissingParent)?
            .checklists
            .push(checklist);
    }
    let mut ignored_actions = 0;
    let mut orphan_comments = 0;
    let mut malformed_comments = 0;
    let mut comment_ids = BTreeSet::new();
    for raw in input.actions {
        let kind: Kind = serde_json::from_str(raw.get()).map_err(|_| Error::InvalidSchema)?;
        if kind.r#type != "commentCard" {
            ignored_actions += 1;
            continue;
        }
        let Ok(a) = serde_json::from_str::<Action>(raw.get()) else {
            malformed_comments += 1;
            continue;
        };
        let Some(card) = cards.get_mut(&a.data.card.id) else {
            orphan_comments += 1;
            continue;
        };
        if a.id.trim().is_empty() {
            return Err(Error::EmptyId);
        }
        if !comment_ids.insert(a.id.clone()) {
            return Err(Error::DuplicateId);
        }
        card.comments.push(Comment {
            id: a.id,
            date: a.date,
            author_id: a.id_member_creator,
            author: a.member_creator,
            text: a.data.text,
        });
    }
    for (_, mut card) in cards {
        if card.id_board.as_ref().is_some_and(|id| id != &input.id) {
            return Err(Error::WrongBoard);
        }
        order!(card.checklists);
        lists
            .get_mut(&card.id_list)
            .ok_or(Error::MissingParent)?
            .cards
            .push(card);
    }
    let mut lists: Vec<_> = lists.into_values().collect();
    for list in &mut lists {
        order!(list.cards);
    }
    order!(lists);
    Ok(Board {
        id: input.id,
        name: input.name,
        lists,
        original: bytes,
        ignored_actions,
        orphan_comments,
        malformed_comments,
    })
}

#[cfg(test)]
mod tests;

pub mod vault;
mod wires;

mod markdown;
