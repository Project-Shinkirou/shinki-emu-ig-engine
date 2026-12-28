use crate::{Game, session, vm::Dialect};
use shinki_emu_abi as abi;
use std::{
    cell::RefCell,
    ffi::c_void,
    panic::{AssertUnwindSafe, catch_unwind},
    path::Path,
    ptr,
};

const ROUTER: usize = 2;
const fn bytes(s: &'static str) -> abi::Bytes {
    abi::Bytes::from_static(s.as_bytes())
}
const PACKAGE: abi::Bytes = bytes("shinki.emu.ig-engine");
const FAMILIES: [abi::Bytes; 2] = [bytes(system_epsilon::FAMILY), bytes(system_omega::FAMILY)];
const NAMES: [abi::Bytes; 2] = [bytes(system_epsilon::NAME), bytes(system_omega::NAME)];
const VERSION: &str = match option_env!("SHINKI_EMU_PRODUCT_VERSION") {
    Some(v) => v,
    None => env!("CARGO_PKG_VERSION"),
};

// These tables contain only pointers to immutable, module-lifetime data.
struct Entries([abi::ImplementationV1; 2]);
unsafe impl Sync for Entries {}
struct Directory(abi::MultiCoreV1);
unsafe impl Sync for Directory {}
static ENTRIES: Entries = Entries([
    abi::ImplementationV1 {
        plugin_id: bytes(system_epsilon::PLUGIN),
        family_id: FAMILIES[0],
        api: &APIS[0],
    },
    abi::ImplementationV1 {
        plugin_id: bytes(system_omega::PLUGIN),
        family_id: FAMILIES[1],
        api: &APIS[1],
    },
]);
static DIRECTORY: Directory = Directory(abi::MultiCoreV1 {
    header: abi::MultiCoreV1::HEADER,
    package_id: PACKAGE,
    entries: ENTRIES.0.as_ptr(),
    count: ENTRIES.0.len(),
    select_game: Some(select_game),
});

fn valid<T>(p: *const T) -> bool {
    !p.is_null() && p.is_aligned()
}
fn boundary(error: *mut abi::Error, f: impl FnOnce() -> Result<(), abi::Status>) -> abi::Status {
    if !error.is_null() && !error.is_aligned() {
        return abi::INVALID_ARGUMENT;
    }
    if !error.is_null() {
        unsafe { error.write(abi::Error::default()) };
    }
    match catch_unwind(AssertUnwindSafe(f)) {
        Ok(Ok(())) => abi::OK,
        Ok(Err(status)) => status,
        Err(_) => abi::PANICKED,
    }
}

struct Configuration([abi::ConfigField; 1]);
// All spans point to immutable static data, with no dynamically owned choices.
unsafe impl Sync for Configuration {}
static CONFIGURATION: Configuration = Configuration([abi::ConfigField {
    id: bytes("save_root"),
    label: bytes("Save directory"),
    group: bytes("Storage"),
    default_value: abi::ConfigValue {
        kind: abi::VALUE_STRING,
        reserved: 0,
        integer: 0,
        number: 0.0,
        text: abi::Bytes::EMPTY,
    },
    integer_min: 0,
    integer_max: 0,
    number_min: 0.0,
    number_max: 0.0,
    max_bytes: abi::MAX_CONFIG_TEXT as u32,
    flags: abi::CONFIG_FLAG_DIRECTORY_PATH,
    choices: ptr::null(),
    choice_count: 0,
    choice_labels: ptr::null(),
    description: bytes("Use a private directory for native saves and configuration."),
    step: 0.0,
    unit: abi::Bytes::EMPTY,
}]);

fn descriptor(index: usize) -> abi::Descriptor {
    let router = index == ROUTER;
    let name = if router {
        bytes("Shinki IG Engine")
    } else {
        NAMES[index]
    };
    let row = &ENTRIES.0[if router { 0 } else { index }];
    abi::Descriptor {
        header: abi::Header::of::<abi::Descriptor>(),
        family_id: if router {
            bytes("ig-engine")
        } else {
            row.family_id
        },
        plugin_id: if router { PACKAGE } else { row.plugin_id },
        version: bytes(VERSION),
        #[cfg(not(target_arch = "wasm32"))]
        behavior: Some(abi::behaviors!(
            abi::CAP_CPU_SURFACE => 1,
            abi::CAP_TEXT_HOOK => 1,
            abi::CAP_ASYNC_TEXT => 1,
            abi::CAP_RENDER_EXTENT => 1,
            abi::GPU_SCENE_SERVICE => 1,
            abi::ASSET_UPSCALE_SERVICE => 1,
        )),
        #[cfg(target_arch = "wasm32")]
        behavior: Some(
            abi::behaviors!(abi::CAP_CPU_SURFACE => 1, abi::CAP_TEXT_HOOK => 1, abi::CAP_ASYNC_TEXT => 1),
        ),
        formats: if router {
            FAMILIES.as_ptr()
        } else {
            &row.family_id
        },
        format_count: if router { 2 } else { 1 },
        configuration: CONFIGURATION.0.as_ptr(),
        configuration_count: CONFIGURATION.0.len(),
        display_name: name,
        family_name: name,
        #[cfg(not(target_arch = "wasm32"))]
        render: abi::RenderExtentSupport {
            min: abi::Extent {
                width: 320,
                height: 180,
            },
            max: abi::Extent {
                width: 4096,
                height: 4096,
            },
            default: abi::Extent::default(),
            flags: abi::RENDER_PRESERVE_ASPECT,
            reserved: 0,
        },
        #[cfg(target_arch = "wasm32")]
        render: abi::RenderExtentSupport::default(),
    }
}
unsafe extern "C" fn describe<const I: usize>(
    out: *mut abi::Descriptor,
    error: *mut abi::Error,
) -> abi::Status {
    boundary(error, || {
        if !valid(out) {
            return Err(abi::INVALID_ARGUMENT);
        }
        unsafe { out.write(descriptor(I)) };
        Ok(())
    })
}

unsafe fn identify(path: abi::Bytes, expected: usize) -> Result<(usize, Game), abi::Status> {
    let root = Path::new(unsafe { path.text(32768) }?);
    if root.as_os_str().is_empty() {
        return Err(abi::INVALID_ARGUMENT);
    }
    let game = Game::identify(root).map_err(|e| match e.kind() {
        std::io::ErrorKind::InvalidData
        | std::io::ErrorKind::UnexpectedEof
        | std::io::ErrorKind::NotFound => abi::NO_MATCH,
        _ => abi::CORE_ERROR,
    })?;
    let selected = usize::from(game.dialect == Dialect::O1);
    if expected != ROUTER && selected != expected {
        return Err(abi::NO_MATCH);
    }
    Ok((selected, game))
}
unsafe extern "C" fn select_game(
    path: abi::Bytes,
    out: *mut *const abi::CoreApi,
    error: *mut abi::Error,
) -> abi::Status {
    boundary(error, || {
        if !valid(out) {
            return Err(abi::INVALID_ARGUMENT);
        }
        unsafe { out.write(ptr::null()) };
        let (index, _) = unsafe { identify(path, ROUTER) }?;
        unsafe { out.write(&APIS[index]) };
        Ok(())
    })
}

thread_local! { static GAME_ID: RefCell<[u8; 64]> = const { RefCell::new([0; 64]) }; }
unsafe extern "C" fn probe<const I: usize>(
    path: abi::Bytes,
    out: *mut abi::ProbeResult,
    error: *mut abi::Error,
) -> abi::Status {
    boundary(error, || {
        if !valid(out) {
            return Err(abi::INVALID_ARGUMENT);
        }
        let (index, game) = unsafe { identify(path, I) }?;
        let mut hash = blake3::Hasher::new();
        for name in game.scripts.names() {
            hash.update(name).update(&[0]);
        }
        let game_id = GAME_ID.with_borrow_mut(|id| {
            id.copy_from_slice(hash.finalize().to_hex().as_bytes());
            abi::Bytes::new(id)
        });
        unsafe {
            out.write(abi::ProbeResult {
                game_id,
                format: FAMILIES[index],
                confidence_permyriad: 9000,
                reserved: 0,
            })
        };
        Ok(())
    })
}
unsafe extern "C" fn open<const I: usize>(
    request: *const abi::OpenRequest,
    out: *mut abi::OpenResult,
    error: *mut abi::Error,
) -> abi::Status {
    boundary(error, || {
        if !valid(out) {
            return Err(abi::INVALID_ARGUMENT);
        }
        unsafe { (&raw mut (*out).session).write(ptr::null_mut()) };
        if !valid(request) || !unsafe { (*request).header.accepts::<abi::OpenRequest>() } {
            return Err(abi::INVALID_ARGUMENT);
        }
        let req = unsafe { &*request };
        if !req.host.header.accepts::<abi::HostServices>() || req.session_epoch == 0 {
            return Err(abi::INVALID_ARGUMENT);
        }
        let descriptor = descriptor(I);
        descriptor
            .render
            .validate_request(!cfg!(target_arch = "wasm32"), req.render_extent)?;
        let entries = unsafe { shinki_emu_sdk::native::config_entries(descriptor, req) }?;
        let mut save_root = None;
        for entry in entries {
            if let ("save_root", shinki_emu_sdk::runtime::ConfigValue::String(path)) =
                (entry.id.as_str(), entry.value)
                && !path.is_empty()
            {
                save_root = Some(std::path::PathBuf::from(path));
            }
        }
        let cancelled = req
            .host
            .cancellation
            .is_cancelled
            .ok_or(abi::INVALID_ARGUMENT)?;
        if unsafe { cancelled(req.host.cancellation.context, req.session_epoch) } != 0 {
            return Err(abi::CANCELLED);
        }
        let (_, game) = unsafe { identify(req.game_path, I) }?;
        let result = unsafe { session::open(game, req, save_root) }.map_err(|message| {
            if !error.is_null() {
                unsafe { (*error).set("IG_OPEN", &message) };
            }
            abi::CORE_ERROR
        })?;
        unsafe { out.write(result) };
        Ok(())
    })
}
unsafe extern "C" fn initialize(
    sink: *const abi::Diagnostics,
    error: *mut abi::Error,
) -> abi::Status {
    boundary(error, || {
        if !valid(sink) {
            return Err(abi::INVALID_ARGUMENT);
        }
        unsafe { abi::diagnostic_bridge::install(*sink) }
    })
}
static DIAGNOSTICS: abi::DiagnosticsSinkV1 = abi::DiagnosticsSinkV1 {
    header: abi::DiagnosticsSinkV1::HEADER,
    initialize: Some(initialize),
};
const fn probe_table<const I: usize>() -> abi::ProbeV1 {
    abi::ProbeV1 {
        header: abi::ProbeV1::HEADER,
        probe: Some(probe::<I>),
    }
}
static PROBES: [abi::ProbeV1; 3] = [
    probe_table::<0>(),
    probe_table::<1>(),
    probe_table::<ROUTER>(),
];
unsafe extern "C" fn extension<const I: usize>(
    name: abi::Bytes,
    version: u32,
    out: *mut *const c_void,
) -> abi::Status {
    if !valid(out) {
        return abi::INVALID_ARGUMENT;
    }
    unsafe { out.write(ptr::null()) };
    if version != 1 {
        return abi::UNSUPPORTED;
    }
    let Ok(name) = (unsafe { name.as_slice(128) }) else {
        return abi::INVALID_ARGUMENT;
    };
    let table = match name {
        abi::VFS_EXTENSION if I < ROUTER => ptr::from_ref(&crate::vfs::TABLES[I]).cast(),
        abi::MULTI_CORE_EXTENSION if I == ROUTER => ptr::from_ref(&DIRECTORY.0).cast(),
        abi::PROBE_EXTENSION => ptr::from_ref(&PROBES[I]).cast(),
        abi::DIAGNOSTICS_EXTENSION => ptr::from_ref(&DIAGNOSTICS).cast(),
        abi::CPU_FRAME_EXTENSION => ptr::from_ref(&session::CPU).cast(),
        abi::AUDIO_OUTPUT_EXTENSION => ptr::from_ref(&abi::AUDIO_OUTPUT_MARKER).cast(),
        abi::SESSION_CONTROL_EXTENSION => ptr::from_ref(&session::CONTROL).cast(),
        abi::SESSION_PAUSE_EXTENSION => ptr::from_ref(&session::PAUSE).cast(),
        abi::SESSION_MENU_EXTENSION if I < ROUTER => ptr::from_ref(&session::menu::MENU).cast(),
        abi::CALLBACK_EXTENSION if I < ROUTER => ptr::from_ref(&session::menu::CALLBACKS.0).cast(),
        _ => return abi::UNSUPPORTED,
    };
    unsafe { out.write(table) };
    abi::OK
}
const fn api<const I: usize>() -> abi::CoreApi {
    abi::CoreApi {
        header: abi::Header::of::<abi::CoreApi>(),
        layout: abi::CORE_LAYOUT,
        describe: Some(describe::<I>),
        open: Some(open::<I>),
        input: Some(session::input),
        state: Some(session::state),
        cancel: Some(session::cancel),
        close: Some(session::close),
        extension: Some(extension::<I>),
    }
}
static APIS: [abi::CoreApi; 3] = [api::<0>(), api::<1>(), api::<ROUTER>()];

#[test]
fn vfs_logical_tables() {
    for (index, api) in APIS.iter().enumerate() {
        let table = unsafe { api.table::<abi::VfsV1>(abi::VFS_EXTENSION, abi::VfsV1::HEADER) }.unwrap();
        assert_eq!(table.is_some_and(|table| table.valid()), index < ROUTER);
    }
}

/// # Safety
/// `out` must be null or writable for one API pointer.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn shinki_emu_query(
    version: u32,
    out: *mut *const abi::CoreApi,
) -> abi::Status {
    if !valid(out) {
        return abi::INVALID_ARGUMENT;
    }
    unsafe { out.write(ptr::null()) };
    if version != abi::ABI_VERSION {
        return abi::UNSUPPORTED;
    }
    unsafe { out.write(&APIS[ROUTER]) };
    abi::OK
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn resident_catalog_and_negotiation() {
        unsafe {
            let mut api = ptr::from_ref(&APIS[0]);
            assert_eq!(shinki_emu_query(0, &mut api), abi::UNSUPPORTED);
            assert!(api.is_null());
            assert_eq!(shinki_emu_query(abi::ABI_VERSION, &mut api), abi::OK);
            (*api).validate().unwrap();
            let ext = (*api).extension.unwrap();
            let mut out = api.cast::<c_void>();
            let id = abi::Bytes::from_static(abi::MULTI_CORE_EXTENSION);
            assert_eq!(ext(id, 2, &mut out), abi::UNSUPPORTED);
            assert!(out.is_null());
            assert_eq!(ext(id, 1, &mut out), abi::OK);
            let catalog = &*out.cast::<abi::MultiCoreV1>();
            let entries = catalog.implementations().unwrap();
            assert_eq!(catalog.package_id.text(128), Ok("shinki.emu.ig-engine"));
            assert_eq!(entries.len(), 2);
            for (row, family) in entries.iter().zip(["system-epsilon", "system-omega"]) {
                let plugin = format!("shinki.emu.{family}");
                assert_eq!(row.plugin_id.text(128), Ok(plugin.as_str()));
                assert_eq!(row.family_id.text(128), Ok(family));
                let mut desc = std::mem::MaybeUninit::uninit();
                assert_eq!(
                    (*row.api).describe.unwrap()(desc.as_mut_ptr(), ptr::null_mut()),
                    abi::OK
                );
                let desc = desc.assume_init();
                desc.validate().unwrap();
                assert_eq!(desc.plugin_id.text(128), Ok(plugin.as_str()));
                assert_eq!(desc.family_id.text(128), Ok(family));
            }
            assert_eq!(catalog.find("other").unwrap_err(), abi::NO_MATCH);
            assert_eq!(
                select_game(bytes("."), &mut api, ptr::null_mut()),
                abi::NO_MATCH
            );
            assert!(api.is_null());
        }
    }

    #[test]
    #[ignore = "requires the three original resource trees; no game execution"]
    fn local_samples_selection() {
        let root = std::path::PathBuf::from(std::env::var_os("IG_GAME_ROOT").unwrap());
        for (name, index) in [("壳之少女", 0), ("恋狱 ～月狂病～", 0), ("FLOWERS 春篇", 1)]
        {
            let path = root.join(name);
            let path = abi::Bytes::new(path.to_str().unwrap().as_bytes());
            let mut api = ptr::null();
            unsafe {
                assert_eq!(select_game(path, &mut api, ptr::null_mut()), abi::OK);
                assert!(ptr::eq(api, &APIS[index]));
                for (i, probe) in PROBES.iter().take(2).enumerate() {
                    let mut result = std::mem::MaybeUninit::uninit();
                    let status = probe.probe.unwrap()(path, result.as_mut_ptr(), ptr::null_mut());
                    assert_eq!(status, if i == index { abi::OK } else { abi::NO_MATCH });
                }
            }
        }
    }
}

#[test]
fn both_ig_implementations_advertise_their_actual_render_path() {
    for index in 0..=ROUTER {
        let d = descriptor(index);
        unsafe { d.validate() }.unwrap();
        for key in [
            abi::CAP_CPU_SURFACE,
            abi::CAP_TEXT_HOOK,
            abi::CAP_ASYNC_TEXT,
        ] {
            assert!(unsafe { d.supports(key, 1) }.unwrap());
        }
        for key in [
            abi::CAP_RENDER_EXTENT,
            abi::GPU_SCENE_SERVICE,
            abi::ASSET_UPSCALE_SERVICE,
        ] {
            assert_eq!(
                unsafe { d.supports(key, 1) }.unwrap(),
                !cfg!(target_arch = "wasm32")
            );
        }
        let supported = !cfg!(target_arch = "wasm32");
        assert_eq!(
            d.render
                .validate_request(
                    supported,
                    abi::Extent {
                        width: 3840,
                        height: 2160
                    }
                )
                .is_ok(),
            supported
        );
        assert!(
            d.render
                .validate_request(
                    supported,
                    abi::Extent {
                        width: 3840,
                        height: 0
                    }
                )
                .is_err()
        );
    }
}
