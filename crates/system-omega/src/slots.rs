//! Script.dll 1000BFD0 and 100151E0 use the same card geometry.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Target {
    Card(u8),
    Page(u8),
    Exit,
    Yes,
    No,
}
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Action {
    Remain,
    Refresh,
    Close,
    Select(u8),
}
#[derive(Default, Debug, Clone, Copy, PartialEq, Eq)]
pub struct Browser {
    pub page: u8,
    pub hover: Option<Target>,
    pub dialog: Option<u8>,
    pub saving: bool,
}

pub fn origin(i: u8) -> (i32, i32) {
    (86 + 553 * i32::from(i / 5), 38 + 103 * i32::from(i % 5))
}
impl Browser {
    pub fn point(&mut self, x: f32, y: f32) {
        let hit = |l: i32, t: i32, w: i32, h: i32| {
            (l as f32..(l + w) as f32).contains(&x) && (t as f32..(t + h) as f32).contains(&y)
        };
        self.hover = if self.dialog.is_some() {
            if hit(527, 379, 71, 34) {
                Some(Target::Yes)
            } else if hit(682, 379, 71, 34) {
                Some(Target::No)
            } else {
                None
            }
        } else if hit(1205, 649, 37, 35) {
            Some(Target::Exit)
        } else if let Some(page) = (0..10u8).find(|&p| hit(945 + 25 * i32::from(p), 581, 20, 20)) {
            Some(Target::Page(page))
        } else {
            (0..10)
                .find(|&i| {
                    let (l, t) = origin(i);
                    hit(l, t, 552, 102)
                })
                .map(Target::Card)
        };
    }
    pub fn cancel(&mut self) -> Action {
        self.hover = None;
        if self.dialog.take().is_some() {
            Action::Remain
        } else {
            Action::Close
        }
    }
    pub fn activate(&mut self, available: impl FnOnce(usize) -> bool) -> Action {
        match (self.dialog, self.hover) {
            (Some(id), Some(Target::Yes)) => Action::Select(id),
            (Some(_), Some(Target::No)) => self.cancel(),
            (None, Some(Target::Page(p))) if p != self.page => {
                self.page = p;
                self.hover = None;
                Action::Refresh
            }
            (None, Some(Target::Exit)) => Action::Close,
            (None, Some(Target::Card(i))) => {
                let id = self.page * 10 + i;
                if (!self.saving || id != 0) && available(usize::from(i)) {
                    self.dialog = Some(id);
                    self.hover = None;
                }
                Action::Remain
            }
            _ => Action::Remain,
        }
    }
}

#[test]
fn manual_slot_zero_is_reserved_and_modal_blocks_page_changes() {
    let mut b = Browser {
        saving: true,
        ..Default::default()
    };
    b.point(86., 38.);
    b.activate(|_| true);
    assert_eq!(b.dialog, None);
    b.point(638., 38.);
    assert_eq!(b.hover, None);
    b.point(1170., 581.);
    assert_eq!(b.activate(|_| false), Action::Refresh);
    b.point(639., 450.);
    b.activate(|_| false);
    assert_eq!(b.dialog, None);
    b.activate(|_| true);
    assert_eq!(b.dialog, Some(99));
    b.point(945., 581.);
    b.activate(|_| true);
    assert_eq!(b.page, 9);
    b.point(527., 379.);
    assert_eq!(b.activate(|_| false), Action::Select(99));
    assert_eq!(b.cancel(), Action::Remain);
    assert_eq!(b.cancel(), Action::Close);
    let mut load = Browser::default();
    load.point(86., 38.);
    load.activate(|_| true);
    assert_eq!(load.dialog, Some(0));
}
