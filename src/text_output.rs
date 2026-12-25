//! One request per committed dialogue event, never per redraw.
use encoding_rs::Encoding;
use shinki_emu_abi as abi;
use shinki_emu_sdk::{
    native::{
        ServiceContext,
        async_text::{AsyncTextClient, PendingReplacement},
    },
    runtime::{MAX_SYMBOL_BYTES, MAX_TEXT_BYTES},
};
use std::{
    cell::Cell,
    sync::{Arc, atomic::Ordering},
};

type Dialogue = (String, String);

enum Response {
    Waiting(PendingReplacement),
    Ready(Dialogue),
}

pub(crate) struct Output {
    services: Arc<ServiceContext>,
    client: Option<AsyncTextClient>,
    last_id: u64,
    epoch: u64,
    response: Cell<Option<Response>>,
}

impl Output {
    /// # Safety
    /// The service entries must be valid for open and the thread-safe host callbacks
    /// must outlive the worker. For synchronous hosts retain host.text in services
    /// so concurrent session cancellation can wake a blocking request.
    pub(crate) unsafe fn new(
        request: &abi::OpenRequest,
        services: Arc<ServiceContext>,
    ) -> Result<Self, String> {
        let sink = unsafe { request.async_text() }.map_err(|_| "invalid async text service")?;
        let client = if let Some(sink) = sink {
            Some(
                unsafe { AsyncTextClient::new(services.clone(), sink) }
                    .ok_or("invalid async text callbacks")?
                    .acknowledge_invalid(),
            )
        } else {
            if request.host.text.request.is_some() && services.text.is_none() {
                return Err("synchronous text service not retained".into());
            }
            if let Some(text) = services.text
                && (text.request.is_none()
                    || text.acknowledge.is_none()
                    || text.invalidate.is_none())
            {
                return Err("incomplete synchronous text callbacks".into());
            }
            None
        };
        Ok(Self {
            services,
            client,
            last_id: 0,
            epoch: 0,
            response: Cell::new(None),
        })
    }

    pub(crate) fn invalidate(&self) {
        self.retire();
        match &self.client {
            Some(client) => client.invalidate(),
            None => self.services.invalidate(),
        }
    }

    fn retire(&self) {
        if let Some(Response::Waiting(mut pending)) = self.response.take() {
            self.client.as_ref().unwrap().cancel(&mut pending);
        }
    }

    fn current(&self) -> bool {
        !self.services.is_cancelled() && self.epoch == self.services.epoch.load(Ordering::Acquire)
    }

    pub(crate) fn pending(&self) -> bool {
        let response = self.response.take();
        let pending = response.is_some() && self.current();
        self.response.set(response);
        pending
    }

    pub(crate) fn skip(&mut self) -> bool {
        let pending = self.pending();
        self.retire();
        pending
    }

    pub(crate) fn submit(
        &mut self,
        speaker: &[u8],
        line: &[u8],
        encoding: &'static Encoding,
    ) -> Result<(), String> {
        if self.client.is_none() && self.services.text.is_none() {
            return Ok(());
        }
        if self.pending() {
            return Err("previous dialogue request still pending".into());
        }
        self.retire();
        self.epoch = self.services.epoch.load(Ordering::Acquire);
        if !self.current() {
            return Err("text session cancelled".into());
        }
        let decode = |bytes, limit| {
            encoding
                .decode_without_bom_handling_and_without_replacement(bytes)
                .filter(|s| s.len() <= limit && !s.contains('\0'))
                .ok_or("invalid encoded dialogue")
        };
        let speaker = decode(speaker, MAX_SYMBOL_BYTES)?;
        let line = decode(line, MAX_TEXT_BYTES)?;
        let items = [
            (abi::TEXT_SPEAKER, speaker.as_ref()),
            (abi::TEXT_DIALOGUE, line.as_ref()),
        ];
        let source = &items[usize::from(speaker.is_empty())..];
        self.last_id = self
            .last_id
            .checked_add(1)
            .ok_or("text request ID exhausted")?;
        let response = if let Some(client) = &self.client {
            Response::Waiting(
                client
                    .submit(self.last_id, source)
                    .map_err(|_| "text submission failed")?,
            )
        } else {
            Response::Ready(self.synchronous(source)?)
        };
        self.response.set(Some(response));
        Ok(())
    }

    /// A completed replacement belongs to display state only, not script/save bytes.
    pub(crate) fn poll(&mut self) -> Result<Option<Dialogue>, String> {
        if !self.current() {
            self.retire();
            return Ok(None);
        }
        let Some(response) = self.response.get_mut().as_mut() else {
            return Ok(None);
        };
        if let Response::Waiting(handle) = response {
            let client = self.client.as_ref().unwrap();
            match client.poll(handle) {
                Ok(None) => return Ok(None),
                Ok(Some(mut items)) => {
                    let line = items.pop().unwrap();
                    *response = Response::Ready((items.pop().unwrap_or_default(), line));
                }
                Err(_) => {
                    self.retire();
                    return Err("text response failed".into());
                }
            }
        }
        let Some(Response::Ready(dialogue)) = self.response.take() else {
            unreachable!()
        };
        Ok(self.current().then_some(dialogue))
    }

    fn synchronous(&self, source: &[(u32, &str)]) -> Result<Dialogue, String> {
        let sink = self.services.text.unwrap();
        let item = |i: usize| abi::TextItem {
            id: i as u64 + 1,
            kind: source[i].0,
            reserved: 0,
            text: abi::Bytes::new(source[i].1.as_bytes()),
        };
        let items = [item(0), item(source.len() - 1)];
        let request = abi::TextRequest {
            session_epoch: self.services.session,
            context_epoch: self.epoch,
            request_id: self.last_id,
            items: items.as_ptr(),
            item_count: source.len(),
        };
        let mut bytes = vec![0; 1024];
        let mut ranges = [abi::TextRange {
            id: 0,
            offset: 0,
            len: 0,
        }; 2];
        loop {
            let mut result = abi::TextResult {
                bytes: bytes.as_mut_ptr(),
                byte_capacity: bytes.len(),
                byte_count: 0,
                items: ranges.as_mut_ptr(),
                item_capacity: source.len(),
                item_count: 0,
            };
            let status = unsafe {
                sink.request.unwrap()(
                    sink.context,
                    &request,
                    &mut result,
                    &mut abi::Error::default(),
                )
            };
            if !self.current() {
                return Err("text session cancelled".into());
            }
            if status == abi::CAPACITY
                && bytes.len() == 1024
                && result.item_count == source.len()
                && result.byte_count > bytes.len()
                && result.byte_count <= 1024 * 1024
            {
                bytes.resize(result.byte_count, 0);
                continue;
            }
            if status != abi::OK && status != abi::CAPACITY {
                return Err("synchronous text request failed".into());
            }
            let ack = unsafe {
                sink.acknowledge.unwrap()(
                    sink.context,
                    self.services.session,
                    self.epoch,
                    self.last_id,
                )
            };
            if ack != abi::OK
                || !self.current()
                || status != abi::OK
                || result.item_count != source.len()
                || result.byte_count > bytes.len()
            {
                return Err("invalid synchronous text response".into());
            }
            let extract = |i: usize, limit: usize| {
                let range = ranges[i];
                range
                    .offset
                    .checked_add(range.len)
                    .filter(|_| range.id == i as u64 + 1 && range.len <= limit)
                    .and_then(|end| bytes[..result.byte_count].get(range.offset..end))
                    .and_then(|span| std::str::from_utf8(span).ok())
                    .filter(|text| !text.contains('\0'))
                    .map(str::to_owned)
                    .ok_or("invalid synchronous text item")
            };
            let speaker = if source.len() == 2 {
                extract(0, MAX_SYMBOL_BYTES)?
            } else {
                String::new()
            };
            return Ok((speaker, extract(source.len() - 1, MAX_TEXT_BYTES)?));
        }
    }
}

impl Drop for Output {
    fn drop(&mut self) {
        self.retire();
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::{
        ffi::c_void,
        sync::atomic::{AtomicBool, AtomicU64},
    };

    #[derive(Default)]
    struct Host {
        cancelled: AtomicU64,
        invalidated: AtomicU64,
        submitted: AtomicU64,
    }

    unsafe extern "C" fn submit(
        ctx: *mut c_void,
        req: *const abi::TextRequest,
        _: *mut abi::Error,
    ) -> abi::Status {
        let host = unsafe { &*ctx.cast::<Host>() };
        host.submitted
            .store(unsafe { (*req).request_id }, Ordering::Release);
        abi::OK
    }

    unsafe extern "C" fn poll(
        _: *mut c_void,
        _: u64,
        _: u64,
        id: u64,
        _: *mut abi::TextResult,
        diagnostic: *mut abi::Error,
    ) -> abi::Status {
        if id == 1 {
            unsafe { (*diagnostic).set("private-code", "private-message") };
            abi::INVALID_ARGUMENT
        } else {
            abi::PENDING
        }
    }

    unsafe extern "C" fn cancel(ctx: *mut c_void, _: u64, _: u64, id: u64) -> abi::Status {
        unsafe { &*ctx.cast::<Host>() }
            .cancelled
            .store(id, Ordering::Release);
        abi::OK
    }

    unsafe extern "C" fn acknowledge(_: *mut c_void, _: u64, _: u64, _: u64) -> abi::Status {
        abi::INVALID_STATE
    }

    unsafe extern "C" fn invalidate(ctx: *mut c_void, _: u64, epoch: u64) {
        unsafe { &*ctx.cast::<Host>() }
            .invalidated
            .store(epoch, Ordering::Release);
    }

    #[test]
    fn redacts_host_errors_and_retires_skipped_or_stale_dialogue() {
        let host = Host::default();
        let services = Arc::new(ServiceContext {
            session: 1,
            epoch: AtomicU64::new(7),
            cancelled: AtomicBool::new(false),
            waiting: AtomicBool::new(false),
            text: None,
            window: None,
            host_cancel: None,
        });
        let sink = abi::AsyncTextServiceV1 {
            version: 1,
            size: size_of::<abi::AsyncTextServiceV1>() as u32,
            context: std::ptr::from_ref(&host).cast_mut().cast(),
            submit: Some(submit),
            poll: Some(poll),
            cancel: Some(cancel),
            acknowledge: Some(acknowledge),
            invalidate: Some(invalidate),
        };
        // The callback context outlives the output and uses only atomics.
        let mut output = Output {
            client: unsafe { AsyncTextClient::new(services.clone(), sink) },
            services,
            last_id: 0,
            epoch: 0,
            response: Cell::new(None),
        };
        let commit = |out: &mut Output| out.submit(b"name", b"source", encoding_rs::UTF_8);
        commit(&mut output).unwrap();
        let error = output.poll().unwrap_err();
        assert!(!error.contains("private") && !error.contains("source"));
        assert_eq!(host.cancelled.load(Ordering::Acquire), 1);
        commit(&mut output).unwrap();
        assert!(output.poll().unwrap().is_none());
        assert!(output.skip());
        assert!(!output.skip());
        assert_eq!(host.cancelled.load(Ordering::Acquire), 2);
        commit(&mut output).unwrap();
        output.invalidate();
        assert_eq!(host.invalidated.load(Ordering::Acquire), 8);
        assert_eq!(host.cancelled.load(Ordering::Acquire), 3);
        assert!(!output.pending());
        assert!(output.poll().unwrap().is_none());
        output.services.cancel();
        assert!(commit(&mut output).is_err());
        assert_eq!(host.submitted.load(Ordering::Acquire), 3);
    }

    unsafe extern "C" fn request(
        ctx: *mut c_void,
        request: *const abi::TextRequest,
        result: *mut abi::TextResult,
        _: *mut abi::Error,
    ) -> abi::Status {
        let host = unsafe { &*ctx.cast::<Host>() };
        let request = unsafe { &*request };
        let result = unsafe { &mut *result };
        let first = host.submitted.swap(request.request_id, Ordering::AcqRel);
        if request.item_count != 2 || (first != 0 && first != request.request_id) {
            return abi::INVALID_ARGUMENT;
        }
        let items = unsafe { std::slice::from_raw_parts(request.items, 2) };
        if items[0].kind != abi::TEXT_SPEAKER
            || items[1].kind != abi::TEXT_DIALOGUE
            || unsafe { items[1].text.text(32) } != Ok("あ")
        {
            return abi::INVALID_ARGUMENT;
        }
        result.item_count = 2;
        result.byte_count = 1026;
        if result.byte_capacity < result.byte_count {
            return abi::CAPACITY;
        }
        if result.item_capacity < 2 {
            return abi::INVALID_ARGUMENT;
        }
        unsafe {
            result.bytes.write(b'A');
            result.bytes.add(1).write_bytes(b'B', 1025);
            result.items.write(abi::TextRange {
                id: 1,
                offset: 0,
                len: 1,
            });
            result.items.add(1).write(abi::TextRange {
                id: 2,
                offset: 1,
                len: 1025,
            });
        }
        abi::OK
    }

    unsafe extern "C" fn ack(ctx: *mut c_void, _: u64, _: u64, id: u64) -> abi::Status {
        let host = unsafe { &*ctx.cast::<Host>() };
        if host.submitted.swap(0, Ordering::AcqRel) == id {
            abi::OK
        } else {
            abi::INVALID_STATE
        }
    }

    #[test]
    fn synchronous_capacity_retry_preserves_identity_and_returns_once() {
        let host = Host::default();
        let mut output = Output {
            services: Arc::new(ServiceContext {
                session: 1,
                epoch: AtomicU64::new(7),
                cancelled: AtomicBool::new(false),
                waiting: AtomicBool::new(false),
                text: Some(abi::TextService {
                    context: std::ptr::from_ref(&host).cast_mut().cast(),
                    request: Some(request),
                    acknowledge: Some(ack),
                    invalidate: Some(invalidate),
                }),
                window: None,
                host_cancel: None,
            }),
            client: None,
            last_id: 0,
            epoch: 0,
            response: Cell::new(None),
        };
        output
            .submit(b"name", &[0x82, 0xa0], encoding_rs::SHIFT_JIS)
            .unwrap();
        assert_eq!(output.poll().unwrap(), Some(("A".into(), "B".repeat(1025))));
        assert!(output.poll().unwrap().is_none());
        assert_eq!(host.submitted.load(Ordering::Acquire), 0);
    }
}
