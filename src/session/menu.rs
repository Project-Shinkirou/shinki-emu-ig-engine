use super::*;
use std::{collections::VecDeque, ffi::c_void};

pub(super) const SAVE_BIT: u32 = 1;
pub(super) const LOAD_BIT: u32 = 2;
pub(super) const HISTORY_BIT: u32 = 4;
pub(super) const SETTINGS_BIT: u32 = 8;

const fn item(bit: u32, icon: u32, label: &'static [u8]) -> abi::SessionMenuItem {
    abi::SessionMenuItem {
        control: abi::CONTROL_CORE_BASE + bit,
        icon,
        label: abi::Bytes::from_static(label),
    }
}
static ITEMS: [abi::SessionMenuItem; 4] = [
    item(SAVE_BIT, abi::MENU_ICON_SAVE, b"Save"),
    item(LOAD_BIT, abi::MENU_ICON_LOAD, b"Load"),
    item(HISTORY_BIT, abi::MENU_ICON_BACKLOG, b"History"),
    item(SETTINGS_BIT, abi::MENU_ICON_SETTINGS, b"Settings"),
];
pub(crate) static MENU: abi::SessionMenuApi = abi::SessionMenuApi {
    header: abi::SessionMenuApi::HEADER,
    items: ITEMS.as_ptr(),
    count: ITEMS.len(),
};
pub(super) fn menu_bit(id: u32) -> Option<u32> {
    ITEMS
        .iter()
        .find(|item| item.control == id)
        .map(|_| id - abi::CONTROL_CORE_BASE)
}

struct Methods([abi::CallbackMethodV1; 2]);
// The callback template and its method names point only to immutable static data.
unsafe impl Sync for Methods {}
static METHODS: Methods = Methods([
    abi::CallbackMethodV1::new(b"can_save", 1, abi::CALLBACK_PURE),
    abi::CallbackMethodV1::new(b"open_save_menu", 1, 0),
]);
pub(crate) struct Template(pub abi::CallbackV1);
unsafe impl Sync for Template {}
pub(crate) static CALLBACKS: Template = Template(abi::CallbackV1 {
    header: abi::CallbackV1::HEADER,
    context: ptr::null_mut(),
    methods: METHODS.0.as_ptr(),
    count: METHODS.0.len(),
    callback: Some(receive),
});

struct Reply {
    epoch: u64,
    id: u64,
    parent: u64,
    method: u32,
    available: bool,
}
#[derive(Default)]
pub(super) struct Replies(Mutex<VecDeque<Reply>>);

unsafe extern "C" fn receive(
    context: *mut c_void,
    raw: *const abi::CallbackMessageV1,
) -> abi::Status {
    boundary(ptr::null_mut(), || {
        let session = unsafe { session_ref(context) }?;
        if raw.is_null() || !raw.is_aligned() {
            return Err(invalid(abi::INVALID_ARGUMENT));
        }
        let msg = unsafe { &*raw };
        let services = &session.shared.services;
        let mut replies = session.replies.0.lock().unwrap();
        if msg.kind == abi::CALLBACK_CANCEL
            && msg.session_epoch == services.session
            && msg.payload.len == 0
        {
            replies.retain(|r| r.id != msg.id || r.epoch != msg.context_epoch);
            return Ok(());
        }
        unsafe {
            msg.check(
                services.session,
                services.epoch.load(Ordering::Acquire),
                &METHODS.0,
            )
        }
        .map_err(invalid)?;
        if msg.kind != abi::CALLBACK_CALL || session.callback.is_none() {
            return Err(invalid(abi::INVALID_STATE));
        }
        if replies.len() >= 32 {
            return Err(invalid(abi::CAPACITY));
        }
        if replies.iter().any(|r| r.id == msg.id) {
            return Err(invalid(abi::INVALID_ARGUMENT));
        }
        let available =
            session.shared.menu.load(Ordering::Acquire) & SAVE_BIT != 0 && !services.is_cancelled();
        if msg.method == 1 && available {
            session.send(Command::Menu(SAVE_BIT))?;
        }
        replies.push_back(Reply {
            epoch: msg.context_epoch,
            id: msg.id,
            parent: msg.parent,
            method: msg.method,
            available,
        });
        Ok(())
    })
}

pub(super) fn flush(session: &Session) {
    let Some(host) = session.callback else { return };
    let services = &session.shared.services;
    loop {
        let Some(reply) = session.replies.0.lock().unwrap().pop_front() else {
            break;
        };
        if services.epoch.load(Ordering::Acquire) != reply.epoch {
            continue;
        }
        let payload = if reply.available {
            b"true".as_slice()
        } else {
            b"false".as_slice()
        };
        let response = abi::CallbackMessageV1 {
            session_epoch: services.session,
            context_epoch: reply.epoch,
            id: reply.id,
            parent: reply.parent,
            kind: abi::CALLBACK_RETURN,
            method: reply.method,
            status: abi::OK,
            reserved: 0,
            payload: abi::Bytes::new(payload),
        };
        unsafe { host.callback.unwrap()(host.context, &response) };
    }
}
