//! E1 4A6360 / 4A79E0. Row numbers are discovery positions, not IDs.
use crate::control::Notebook;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Hit {
    Row(usize),
    Page(usize),
    Decide,
}

pub const PAGE_X: [i32; 4] = [116, 173, 252, 310];

pub struct Selection {
    index: u8,
    people: bool,
    page: usize,
    selected: [u8; 4],
    count: usize,
}

impl Selection {
    pub fn new(index: u8) -> Option<Self> {
        // 4A788C and 4AB648 use the same two-way table.
        let people = match index {
            0 | 1 | 3 | 6 | 7 | 10 | 14 | 16 | 23..=26 => false,
            2 | 4 | 5 | 8 | 9 | 11..=13 | 15 | 17..=22 => true,
            _ => return None,
        };
        Some(Self {
            index,
            people,
            page: 0,
            selected: [0; 4],
            count: 0,
        })
    }

    pub fn people(&self) -> bool {
        self.people
    }

    pub fn page(&self) -> usize {
        self.page
    }

    pub fn rows<'a>(&self, book: &'a Notebook) -> &'a [u8] {
        if self.people {
            book.people()
        } else {
            let start = self.page * 20;
            &book.order()[start..book.order().len().min(start + 20)]
        }
    }

    pub fn enabled(&self, id: u8) -> bool {
        // 4A6751 sets D17 by discovery position without compacting the list.
        match self.index {
            4 => matches!(id, 2 | 5..=12 | 18 | 26 | 27 | 29),
            8 => matches!(id, 2 | 6..=11 | 32..=36),
            9 | 20 => matches!(id, 1 | 4 | 13..=17 | 19 | 20 | 22..=24 | 31 | 38 | 39),
            17 | 18 => matches!(id, 17 | 19..=22),
            21 | 22 => matches!(id, 17 | 19 | 20 | 22),
            _ => true,
        }
    }

    pub fn selected(&self, id: u8) -> bool {
        self.selected[..self.count].contains(&id)
    }

    pub fn complete(&self) -> bool {
        self.count == if self.index == 4 { 3 } else { 1 }
    }

    pub fn hit(&self, book: &Notebook, x: i32, y: i32) -> Option<Hit> {
        if self.complete() && (558..658).contains(&x) && (541..581).contains(&y) {
            return Some(Hit::Decide);
        }
        if !self.people && book.order().len() > 20 && (535..572).contains(&y) {
            return PAGE_X
                .iter()
                .position(|&left| (left..left + 37).contains(&x))
                .map(Hit::Page);
        }
        if !(106..526).contains(&y) || (y - 106) % 21 == 20 {
            return None;
        }
        let column = match x {
            94..226 if self.people => 0,
            264..396 if self.people => 1,
            94..394 if !self.people => 0,
            _ => return None,
        };
        let row = column * 20 + ((y - 106) / 21) as usize;
        self.rows(book)
            .get(row)
            .filter(|&&id| self.enabled(id))
            .map(|_| Hit::Row(row))
    }

    pub fn activate(&mut self, book: &Notebook, hit: Hit) -> Option<[u8; 4]> {
        match hit {
            Hit::Decide if self.complete() => {
                // 4AB2CD sorts only the occupied prefix of D10 before resuming.
                self.selected[..self.count].sort_unstable();
                return Some(self.selected);
            }
            Hit::Page(button) if !self.people && book.order().len() > 20 => {
                let last = (book.order().len() - 1) / 20;
                self.page = match button {
                    0 => 0,
                    1 => self.page.checked_sub(1).unwrap_or(last),
                    2 => (self.page + 1) % (last + 1),
                    3 => last,
                    _ => return None,
                };
            }
            Hit::Row(row) => {
                let &id = self.rows(book).get(row)?;
                if !self.enabled(id) {
                    return None;
                }
                if let Some(at) = self.selected[..self.count].iter().position(|&n| n == id) {
                    self.selected.copy_within(at + 1..self.count, at);
                    self.count -= 1;
                    self.selected[self.count] = 0;
                } else if !self.complete() {
                    self.selected[self.count] = id;
                    self.count += 1;
                }
            }
            _ => {}
        }
        None
    }
}

// 4443B0 initializes the item art lookup, including four versioned entries.
pub fn item_picture(id: u8, version: u8) -> u8 {
    match id {
        11 => 3,
        12 if version >= 4 => 6,
        21 => 4,
        23 => 5,
        28 if version >= 4 => 30,
        29 => 7,
        34 => 9,
        35 => 10,
        38 => 11,
        40 => 13,
        41 => 39,
        54 => 14,
        55 => 42,
        56 => 37,
        66 => 15,
        67 if version < 2 => 16,
        67 => 29,
        68 => 21,
        71 => 17,
        74..=76 => id - 56,
        81 => 22,
        83 => 40,
        85 if version >= 2 => 24,
        87 => 23,
        88 | 89 => id - 63,
        92 => 27,
        94 => 28,
        96 | 97 => id - 65,
        _ => 0,
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::{
        Revision,
        control::{State, Update},
    };

    fn state(tag: u8, ids: impl IntoIterator<Item = u8>) -> State {
        let mut state = State::new(Revision::E1);
        for index in ids {
            state
                .update(Update::Notebook {
                    tag,
                    index,
                    value: 1,
                })
                .unwrap();
        }
        state
    }

    #[test]
    fn disabled_rows_keep_their_positions_and_removal_compacts_before_sorting() {
        let state = state(0x60, [29, 4, 18, 2, 6]);
        let book = state.notebook().unwrap();
        let mut list = Selection::new(4).unwrap();
        assert_eq!(list.hit(book, 94, 126), None);
        assert_eq!(list.hit(book, 94, 127), None);
        assert_eq!(list.hit(book, 94, 148), Some(Hit::Row(2)));
        for i in [0, 2, 3, 2] {
            list.activate(book, Hit::Row(i));
        }
        assert_eq!(list.hit(book, 558, 541), None);
        list.activate(book, Hit::Row(4));
        assert_eq!(list.activate(book, Hit::Decide), Some([2, 6, 29, 0]));
    }

    #[test]
    fn evidence_wraps_and_confirms_the_discovered_id_not_the_visible_row() {
        let state = state(0x68, (1..=21).rev());
        let book = state.notebook().unwrap();
        let mut list = Selection::new(3).unwrap();
        list.activate(book, Hit::Page(1));
        assert_eq!(list.rows(book), &[1]);
        assert_eq!(list.hit(book, 393, 127), None);
        list.activate(book, Hit::Row(0));
        list.activate(book, Hit::Page(2));
        list.activate(book, Hit::Row(0));
        assert_eq!(list.activate(book, Hit::Decide), Some([1, 0, 0, 0]));
    }
}
