//! S3 → 탐색기 끌어다 놓기: 목록에서 고른 객체·폴더를 끌어 탐색기(폴더 창, 바탕 화면)에 놓으면 그 자리에 다운로드한다.
//!
//! Windows의 "가상 파일" 끌기를 쓴다(`FileGroupDescriptorW` + `FileContents`). 놓인 쪽(탐색기)이 놓인 폴더에 파일을 만들고,
//! 내용은 우리가 주는 스트림에서 읽는다. 같은 이름이 있을 때 묻기와 진행 창은 탐색기가 하고, 우리는 그 진행을 S3 화면의
//! 작업 줄("탐색기로 다운로드")에도 보인다(거기서 취소하면 남은 내용을 주지 않는다).
//!
//! - 끌기(`DoDragDrop`)는 본창의 줄(메인 스레드)에서 한다: 화면이 끌기를 시작하는 순간(마우스를 누른 채) 불러야 한다.
//!   누르기를 받은 웹뷰의 창이 잡고 있는 마우스는 끌기 전에 놓아 준다(그러지 않으면 OLE가 커서의 움직임을 받지 못한다).
//! - 데이터 객체와 스트림은 MTA에 만들어 둔다. 그래야 탐색기가 다른 프로세스에서 부르는 일(파일 목록 묻기, 내용 읽기)이
//!   본창의 줄을 거치지 않고 COM의 일꾼 스레드에서 돈다(내려받는 동안 화면이 멈추지 않는다). 그러려면 객체가 "민첩(agile)"하지
//!   않아야 한다: windows-rs의 `#[implement]`는 기본으로 자유 스레드 마샬러를 붙이는데, 그러면 본창의 줄이 대리자 대신 객체를
//!   그대로 받고 다른 프로세스로 넘길 때 본창의 줄에 묶인다. 그래서 `Agile = false`로 만든다.
//! - 파일 목록은 놓기가 정해진 뒤(단추를 뗀 뒤)에만 기다린다. 끄는 동안 지나가는 창(웹뷰 등)이 물으면, 아직 다 읽지 않았으면
//!   기다리지 않고 거절한다(끄는 도중에 멈추지 않게).
//! - 비동기 끌기(`IDataObjectAsyncCapability`)를 지원해, 탐색기가 놓은 뒤 자기 쪽 일꾼 스레드에서 내용을 읽는다.
//! - 끌던 것을 Cypher 창 위에서 놓으면 놓지 않은 것으로 한다(웹뷰가 가상 파일을 임시 파일로 받아 버리지 않게).
//! - 폴더를 고르면 그 아래를 목록으로 읽어야 한다: 끌기를 시작할 때 뒤에서 읽기 시작하고(1,000개씩), 탐색기가 파일 목록을
//!   물으면 다 읽을 때까지 기다린다. 끌기를 그만두면 읽기도 멈춘다. 저장소에는 [다운로드]와 같은 요청만 보낸다.

use super::{plan_download, sink_of, start_job, walk, Body, Client, Item, Job, JobEvent, Remote, Run, CANCELED, TICK};
use serde::Serialize;
use std::collections::HashSet;
use std::ffi::c_void;
use std::io::Read;
use std::mem::ManuallyDrop;
use std::path::Path;
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::sync::{mpsc, Arc, Condvar, Mutex, OnceLock};
use std::time::Instant;
use tauri::{AppHandle, Emitter};
use windows::core::{implement, Interface, Ref, BOOL, HRESULT};
use windows::Win32::Foundation::{
    GlobalFree, DATA_S_SAMEFORMATETC, DRAGDROP_S_CANCEL, DRAGDROP_S_DROP, DRAGDROP_S_USEDEFAULTCURSORS, DV_E_FORMATETC, DV_E_LINDEX, E_ABORT, E_FAIL, E_INVALIDARG,
    E_NOTIMPL, E_OUTOFMEMORY, HGLOBAL, OLE_E_ADVISENOTSUPPORTED, POINT, S_FALSE, S_OK, STG_E_ACCESSDENIED, STG_E_INVALIDFUNCTION, STG_E_INVALIDPOINTER,
    STG_E_READFAULT,
};
use windows::Win32::Storage::FileSystem::{FILE_ATTRIBUTE_DIRECTORY, FILE_ATTRIBUTE_NORMAL};
use windows::Win32::System::Com::Marshal::CoMarshalInterThreadInterfaceInStream;
use windows::Win32::System::Com::StructuredStorage::CoGetInterfaceAndReleaseStream;
use windows::Win32::System::Com::{
    CoIncrementMTAUsage, CoInitializeEx, CoUninitialize, IAdviseSink, IBindCtx, IDataObject, IDataObject_Impl, IEnumFORMATETC, IEnumSTATDATA, ISequentialStream_Impl,
    IStream, IStream_Impl, COINIT_MULTITHREADED, DATADIR_GET, DVASPECT_CONTENT, FORMATETC, LOCKTYPE, STATFLAG, STATSTG, STGC, STGMEDIUM, STGMEDIUM_0,
    STGTY_STREAM, STREAM_SEEK, STREAM_SEEK_CUR, STREAM_SEEK_END, STREAM_SEEK_SET, TYMED_HGLOBAL, TYMED_ISTREAM,
};
use windows::Win32::System::DataExchange::RegisterClipboardFormatW;
use windows::Win32::System::Memory::{GlobalAlloc, GlobalLock, GlobalUnlock, GHND};
use windows::Win32::System::Ole::{DoDragDrop, IDropSource, IDropSource_Impl, OleInitialize, DROPEFFECT, DROPEFFECT_COPY, DROPEFFECT_NONE};
use windows::Win32::System::SystemServices::{MK_LBUTTON, MODIFIERKEYS_FLAGS};
use windows::Win32::System::Threading::GetCurrentProcessId;
use windows::Win32::UI::Shell::{
    IDataObjectAsyncCapability, IDataObjectAsyncCapability_Impl, SHCreateStdEnumFmtEtc, CFSTR_FILECONTENTS, CFSTR_FILEDESCRIPTORW, CFSTR_PREFERREDDROPEFFECT,
    FD_ATTRIBUTES, FD_FILESIZE, FD_PROGRESSUI, FD_UNICODE, FILEDESCRIPTORW, FILEGROUPDESCRIPTORW,
};
use windows::Win32::UI::Input::KeyboardAndMouse::{GetAsyncKeyState, GetCapture, ReleaseCapture, VK_LBUTTON, VK_RBUTTON};
use windows::Win32::UI::WindowsAndMessaging::{GetAncestor, GetCursorPos, GetSystemMetrics, GetWindowThreadProcessId, WindowFromPoint, GA_ROOT, SM_SWAPBUTTON};

/// 한 번에 끌어 놓을 수 있는 파일·폴더 수(그보다 많으면 [다운로드]를 쓴다).
const MAX_ENTRIES: usize = 10_000;
/// 파일 이름 칸의 길이(끝의 0 포함): 놓인 폴더 아래의 경로가 이보다 길면 그 파일은 뺀다.
const NAME_MAX: usize = 260;

/// 놓을 것 하나: 놓인 폴더 아래의 상대 경로(UTF-16, `\`로 이음)와 그 객체.
struct Entry {
    name: Vec<u16>,
    folder: bool,
    key: String,
    size: u64,
}

/// 탐색기가 놓기를 마친 결과.
#[derive(Clone)]
enum End {
    Done,
    Canceled,
    Failed(String),
}

/// 끌기 하나의 상태: 데이터 객체·스트림(MTA)과 작업 줄(일꾼 스레드)이 함께 본다.
struct Shared {
    client: Arc<Client>,
    bucket: String,
    base: String,
    items: Vec<Item>,
    /// 목록 읽기를 멈출 때 쓴다(끌기를 그만두거나 작업을 취소하면).
    lister: Arc<Job>,
    listing: Mutex<Option<Result<Arc<Vec<Entry>>, String>>>,
    changed: Condvar,
    canceled: AtomicBool,
    bytes: AtomicU64,
    files: AtomicU64,
    failures: Mutex<Vec<(String, String)>>,
    current: Mutex<String>,
    in_op: AtomicBool,
    /// 놓기가 정해졌다(단추를 뗐다). 그 전에는 파일 목록을 기다리지 않는다.
    dropping: AtomicBool,
    released: AtomicBool,
    end: Mutex<Option<End>>,
}

impl Shared {
    fn new(client: Arc<Client>, handle: u32, bucket: String, base: String, items: Vec<Item>) -> Arc<Shared> {
        Arc::new(Shared {
            client,
            bucket,
            base,
            items,
            lister: Arc::new(Job { handle, cancel: AtomicBool::new(false), answer: Mutex::new(None) }),
            listing: Mutex::new(None),
            changed: Condvar::new(),
            canceled: AtomicBool::new(false),
            bytes: AtomicU64::new(0),
            files: AtomicU64::new(0),
            failures: Mutex::new(Vec::new()),
            current: Mutex::new(String::new()),
            in_op: AtomicBool::new(false),
            dropping: AtomicBool::new(false),
            released: AtomicBool::new(false),
            end: Mutex::new(None),
        })
    }

    fn lock<T>(mutex: &Mutex<T>) -> std::sync::MutexGuard<'_, T> {
        mutex.lock().unwrap_or_else(|e| e.into_inner())
    }

    /// 고른 것들을 놓을 것의 목록으로 편다(폴더는 그 아래를 읽는다). 뒤에서 한 번 부른다.
    fn list(&self) {
        let sink: super::Sink = Box::new(|_| {});
        let mut run = Run { job: self.lister.clone(), sink, event: JobEvent::default(), last: Instant::now(), streak: 0 };
        let result = self.remotes(&mut run).and_then(|remotes| {
            let mut skipped = Vec::new();
            let entries = entries_of(remotes, &self.base, &mut skipped)?;
            Self::lock(&self.failures).extend(skipped);
            Ok(Arc::new(entries))
        });
        *Self::lock(&self.listing) = Some(result);
        self.changed.notify_all();
    }

    /// 고른 것들을 객체로 편다(폴더는 그 아래를 읽는다). 한도를 넘으면 그 자리에서 멈춘다.
    fn remotes(&self, run: &mut Run) -> Result<Vec<Remote>, String> {
        let too_many = || format!("파일이 너무 많습니다({MAX_ENTRIES}개까지). [다운로드]를 쓰세요.");
        let mut found = Vec::new();
        for item in &self.items {
            if item.key.ends_with('/') {
                walk(&self.client, &self.bucket, &item.key, run, |_, objects| {
                    found.extend(objects.into_iter().map(|object| Remote { key: object.key, size: object.size }));
                    if found.len() > MAX_ENTRIES { Err(too_many()) } else { Ok(()) }
                })?;
            } else {
                found.push(Remote { key: item.key.clone(), size: item.size });
            }
            if found.len() > MAX_ENTRIES {
                return Err(too_many());
            }
        }
        Ok(found)
    }

    /// 놓을 것의 목록. 놓기가 정해졌으면 다 읽을 때까지 기다리고, 아니면(끄는 동안 지나가는 창이 묻는 것) 기다리지 않는다.
    fn entries(&self) -> Result<Arc<Vec<Entry>>, String> {
        let mut listing = Self::lock(&self.listing);
        loop {
            if let Some(result) = listing.as_ref() {
                return result.clone();
            }
            if !self.dropping.load(Ordering::SeqCst) {
                return Err("아직 목록을 읽는 중입니다.".into());
            }
            listing = self.changed.wait(listing).unwrap_or_else(|e| e.into_inner());
        }
    }

    fn cancel(&self) {
        self.canceled.store(true, Ordering::SeqCst);
        self.lister.stop();
        self.changed.notify_all();
    }

    fn finish(&self, end: End) {
        let mut slot = Self::lock(&self.end);
        if slot.is_none() {
            *slot = Some(end);
        }
        drop(slot);
        self.changed.notify_all();
    }

    fn fail(&self, key: &str, why: &str) {
        Self::lock(&self.failures).push((key.to_string(), why.to_string()));
        self.changed.notify_all();
    }

}

/// 객체들을 놓을 것으로: 보고 있던 폴더(`base`) 아래의 경로를 그대로 펴고(내려받기와 같은 이름 다듬기), 위 폴더도 함께 적는다.
/// 경로가 너무 길어 담을 수 없는 것은 빼고 `skipped`에 적는다.
fn entries_of(remotes: Vec<Remote>, base: &str, skipped: &mut Vec<(String, String)>) -> Result<Vec<Entry>, String> {
    let mut out = Vec::new();
    let mut folders: HashSet<String> = HashSet::new();
    for target in plan_download(remotes, base, Path::new("")) {
        let parts: Vec<String> = target.path.iter().map(|part| part.to_string_lossy().into_owned()).collect();
        if parts.is_empty() {
            continue;
        }
        let full = parts.join("\\");
        if full.encode_utf16().count() >= NAME_MAX {
            skipped.push((target.remote.key.clone(), "경로가 너무 길어 탐색기로 놓을 수 없습니다. [다운로드]를 쓰세요.".into()));
            continue;
        }
        // 위 폴더들(폴더 자리 객체면 자기도 폴더다): 아직 적지 않았으면 먼저 적는다(안의 파일보다 앞에 와야 한다).
        let upto = if target.folder { parts.len() } else { parts.len() - 1 };
        for depth in 1..=upto {
            let folder = parts[..depth].join("\\");
            if folders.insert(folder.to_lowercase()) {
                out.push(Entry { name: folder.encode_utf16().collect(), folder: true, key: String::new(), size: 0 });
            }
        }
        if !target.folder {
            out.push(Entry { name: full.encode_utf16().collect(), folder: false, key: target.remote.key, size: target.remote.size });
        }
        if out.len() > MAX_ENTRIES {
            return Err(format!("파일이 너무 많습니다({MAX_ENTRIES}개까지). [다운로드]를 쓰세요."));
        }
    }
    Ok(out)
}

// ───────────────────────── 데이터 형식 ─────────────────────────

/// (파일 목록, 파일 내용, 바라는 놓기 방식) 형식 번호.
fn format_ids() -> (u16, u16, u16) {
    static IDS: OnceLock<(u16, u16, u16)> = OnceLock::new();
    // SAFETY: 이름 글자는 상수다.
    *IDS.get_or_init(|| unsafe {
        (
            RegisterClipboardFormatW(CFSTR_FILEDESCRIPTORW) as u16,
            RegisterClipboardFormatW(CFSTR_FILECONTENTS) as u16,
            RegisterClipboardFormatW(CFSTR_PREFERREDDROPEFFECT) as u16,
        )
    })
}

fn formatetc(format: u16, tymed: u32, lindex: i32) -> FORMATETC {
    FORMATETC { cfFormat: format, ptd: std::ptr::null_mut(), dwAspect: DVASPECT_CONTENT.0, lindex, tymed }
}

/// 바이트를 옮길 수 있는 전역 메모리에 담는다(받는 쪽이 푼다).
fn global(bytes: &[u8]) -> windows::core::Result<HGLOBAL> {
    // SAFETY: 할당한 크기만큼만 쓰고, 잠갔다가 푼다. 실패하면 놓아 준다.
    unsafe {
        let handle = GlobalAlloc(GHND, bytes.len().max(1))?;
        let at = GlobalLock(handle) as *mut u8;
        if at.is_null() {
            let _ = GlobalFree(Some(handle));
            return Err(E_OUTOFMEMORY.into());
        }
        std::ptr::copy_nonoverlapping(bytes.as_ptr(), at, bytes.len());
        let _ = GlobalUnlock(handle);
        Ok(handle)
    }
}

/// 파일 목록(`FILEGROUPDESCRIPTORW`)의 바이트.
fn descriptor_bytes(entries: &[Entry]) -> Vec<u8> {
    let head = std::mem::offset_of!(FILEGROUPDESCRIPTORW, fgd);
    let size = std::mem::size_of::<FILEDESCRIPTORW>();
    let mut out = vec![0u8; head + size * entries.len()];
    out[..4].copy_from_slice(&(entries.len() as u32).to_ne_bytes());
    for (index, entry) in entries.iter().enumerate() {
        let mut flags = FD_ATTRIBUTES.0 | FD_PROGRESSUI.0 | FD_UNICODE.0;
        if !entry.folder {
            flags |= FD_FILESIZE.0;
        }
        let mut descriptor = FILEDESCRIPTORW {
            dwFlags: flags as u32,
            dwFileAttributes: if entry.folder { FILE_ATTRIBUTE_DIRECTORY.0 } else { FILE_ATTRIBUTE_NORMAL.0 },
            nFileSizeHigh: (entry.size >> 32) as u32,
            nFileSizeLow: entry.size as u32,
            ..Default::default()
        };
        // 구조체가 꽉 채워진(packed) 모양이라 칸을 통째로 바꿔 넣는다.
        let length = entry.name.len().min(NAME_MAX - 1);
        let mut name = [0u16; NAME_MAX];
        name[..length].copy_from_slice(&entry.name[..length]);
        descriptor.cFileName = name;
        // SAFETY: 구조체 하나를 그 크기만큼의 바이트로 읽는다.
        let bytes = unsafe { std::slice::from_raw_parts(&descriptor as *const FILEDESCRIPTORW as *const u8, size) };
        out[head + index * size..head + (index + 1) * size].copy_from_slice(bytes);
    }
    out
}

// ───────────────────────── 데이터 객체 ─────────────────────────

#[implement(IDataObject, IDataObjectAsyncCapability, Agile = false)]
struct DataObject {
    shared: Arc<Shared>,
}

impl Drop for DataObject {
    fn drop(&mut self) {
        self.shared.released.store(true, Ordering::SeqCst);
        self.shared.changed.notify_all();
    }
}

impl IDataObject_Impl for DataObject_Impl {
    fn GetData(&self, format: *const FORMATETC) -> windows::core::Result<STGMEDIUM> {
        // SAFETY: 부르는 쪽이 준 구조체를 읽기만 한다.
        let format = unsafe { format.as_ref() }.ok_or(windows::core::Error::from(E_INVALIDARG))?;
        let (descriptor, contents, effect) = format_ids();
        let wants = |tymed: u32| format.tymed & tymed != 0;
        let failed = |why: String| windows::core::Error::new(E_FAIL, why);
        if format.cfFormat == descriptor && wants(TYMED_HGLOBAL.0 as u32) {
            let entries = self.shared.entries().map_err(failed)?;
            let handle = global(&descriptor_bytes(&entries))?;
            return Ok(STGMEDIUM { tymed: TYMED_HGLOBAL.0 as u32, u: STGMEDIUM_0 { hGlobal: handle }, pUnkForRelease: ManuallyDrop::new(None) });
        }
        if format.cfFormat == contents && wants(TYMED_ISTREAM.0 as u32) {
            let entries = self.shared.entries().map_err(failed)?;
            let entry = usize::try_from(format.lindex).ok().and_then(|index| entries.get(index)).filter(|entry| !entry.folder).ok_or(windows::core::Error::from(DV_E_LINDEX))?;
            if self.shared.canceled.load(Ordering::SeqCst) {
                return Err(E_ABORT.into());
            }
            let stream: IStream = Stream { shared: self.shared.clone(), key: entry.key.clone(), size: entry.size, state: Mutex::new(Reading::default()) }.into();
            return Ok(STGMEDIUM { tymed: TYMED_ISTREAM.0 as u32, u: STGMEDIUM_0 { pstm: ManuallyDrop::new(Some(stream)) }, pUnkForRelease: ManuallyDrop::new(None) });
        }
        if format.cfFormat == effect && wants(TYMED_HGLOBAL.0 as u32) {
            let handle = global(&DROPEFFECT_COPY.0.to_ne_bytes())?;
            return Ok(STGMEDIUM { tymed: TYMED_HGLOBAL.0 as u32, u: STGMEDIUM_0 { hGlobal: handle }, pUnkForRelease: ManuallyDrop::new(None) });
        }
        Err(DV_E_FORMATETC.into())
    }

    fn GetDataHere(&self, _format: *const FORMATETC, _medium: *mut STGMEDIUM) -> windows::core::Result<()> {
        Err(E_NOTIMPL.into())
    }

    fn QueryGetData(&self, format: *const FORMATETC) -> HRESULT {
        // SAFETY: 부르는 쪽이 준 구조체를 읽기만 한다.
        let Some(format) = (unsafe { format.as_ref() }) else { return E_INVALIDARG };
        let (descriptor, contents, effect) = format_ids();
        let global = format.tymed & TYMED_HGLOBAL.0 as u32 != 0;
        let stream = format.tymed & TYMED_ISTREAM.0 as u32 != 0;
        if ((format.cfFormat == descriptor || format.cfFormat == effect) && global) || (format.cfFormat == contents && stream) {
            S_OK
        } else {
            DV_E_FORMATETC
        }
    }

    fn GetCanonicalFormatEtc(&self, _given: *const FORMATETC, out: *mut FORMATETC) -> HRESULT {
        // SAFETY: 부르는 쪽이 준 자리에 쓴다.
        if let Some(out) = unsafe { out.as_mut() } {
            out.ptd = std::ptr::null_mut();
        }
        DATA_S_SAMEFORMATETC
    }

    fn SetData(&self, _format: *const FORMATETC, _medium: *const STGMEDIUM, _release: BOOL) -> windows::core::Result<()> {
        Err(E_NOTIMPL.into())
    }

    fn EnumFormatEtc(&self, direction: u32) -> windows::core::Result<IEnumFORMATETC> {
        if direction != DATADIR_GET.0 as u32 {
            return Err(E_NOTIMPL.into());
        }
        let (descriptor, contents, effect) = format_ids();
        let list = [
            formatetc(descriptor, TYMED_HGLOBAL.0 as u32, -1),
            formatetc(contents, TYMED_ISTREAM.0 as u32, -1),
            formatetc(effect, TYMED_HGLOBAL.0 as u32, -1),
        ];
        // SAFETY: 목록을 복사해 가는 셸의 열거자를 만든다.
        unsafe { SHCreateStdEnumFmtEtc(&list) }
    }

    fn DAdvise(&self, _format: *const FORMATETC, _advf: u32, _sink: Ref<IAdviseSink>) -> windows::core::Result<u32> {
        Err(OLE_E_ADVISENOTSUPPORTED.into())
    }

    fn DUnadvise(&self, _connection: u32) -> windows::core::Result<()> {
        Err(OLE_E_ADVISENOTSUPPORTED.into())
    }

    fn EnumDAdvise(&self) -> windows::core::Result<IEnumSTATDATA> {
        Err(OLE_E_ADVISENOTSUPPORTED.into())
    }
}

impl IDataObjectAsyncCapability_Impl for DataObject_Impl {
    fn SetAsyncMode(&self, _async: BOOL) -> windows::core::Result<()> {
        Ok(())
    }

    fn GetAsyncMode(&self) -> windows::core::Result<BOOL> {
        Ok(true.into())
    }

    fn StartOperation(&self, _context: Ref<IBindCtx>) -> windows::core::Result<()> {
        self.shared.in_op.store(true, Ordering::SeqCst);
        Ok(())
    }

    fn InOperation(&self) -> windows::core::Result<BOOL> {
        Ok(self.shared.in_op.load(Ordering::SeqCst).into())
    }

    fn EndOperation(&self, result: HRESULT, _context: Ref<IBindCtx>, _effects: u32) -> windows::core::Result<()> {
        self.shared.in_op.store(false, Ordering::SeqCst);
        // 사용자가 탐색기의 진행 창에서 취소한 것(E_ABORT, ERROR_CANCELLED)은 실패가 아니다.
        let end = if result.is_ok() {
            End::Done
        } else if result == E_ABORT || result.0 as u32 == 0x800704C7 || self.shared.canceled.load(Ordering::SeqCst) {
            End::Canceled
        } else {
            End::Failed(format!("탐색기가 복사를 마치지 못했습니다(0x{:08X}).", result.0 as u32))
        };
        self.shared.finish(end);
        Ok(())
    }
}

// ───────────────────────── 내용 스트림 ─────────────────────────

/// 객체 하나의 내용을 저장소에서 받아 탐색기에 흘려 준다. 처음 읽을 때 요청을 보내고, 자리를 옮기면 그 자리부터 다시 받는다(Range).
#[implement(IStream, Agile = false)]
struct Stream {
    shared: Arc<Shared>,
    key: String,
    size: u64,
    state: Mutex<Reading>,
}

#[derive(Default)]
struct Reading {
    reader: Option<Box<dyn Read + Send + Sync>>,
    pos: u64,
    /// 끝까지 읽었다(다시 읽으면 0바이트로 끝을 알린다. 끝 자리부터 다시 요청하지 않는다: 저장소는 그 범위를 거절한다).
    eof: bool,
    counted: bool,
}

impl Stream {
    fn open(&self, from: u64) -> Result<Box<dyn Read + Send + Sync>, String> {
        let mut request = self.shared.client.object("GET", &self.shared.bucket, &self.key);
        if from > 0 {
            request.headers.push(("range".into(), format!("bytes={from}-")));
        }
        let response = self.shared.client.send(&request, Body::None).map_err(|fail| fail.text)?;
        // 이어 받기: 저장소가 범위 요청을 무시하고 처음부터 보내면(200) 앞부분이 뒤에 다시 붙은 파일이 된다. 받지 않고 실패로 둔다.
        if from > 0 {
            let ranged = response.status() == 206
                && response.header("content-range").is_some_and(|range| range.trim().starts_with(&format!("bytes {from}-")));
            if !ranged {
                return Err("저장소가 이어서 다운로드하기를 지원하지 않습니다. 처음부터 다시 다운로드해 주세요.".into());
            }
        }
        Ok(Box::new(response.into_reader()))
    }

    fn done(&self, state: &mut Reading) {
        if !state.counted {
            state.counted = true;
            self.shared.files.fetch_add(1, Ordering::SeqCst);
            self.shared.changed.notify_all();
        }
    }
}

impl Drop for Stream {
    fn drop(&mut self) {
        // 끝까지 읽지 않고 놓은 빈 파일도 받은 것으로 센다.
        let state = self.state.get_mut().unwrap_or_else(|e| e.into_inner());
        if !state.counted && self.size == 0 {
            self.shared.files.fetch_add(1, Ordering::SeqCst);
        }
    }
}

impl ISequentialStream_Impl for Stream_Impl {
    fn Read(&self, buffer: *mut c_void, length: u32, read: *mut u32) -> HRESULT {
        // SAFETY: 부르는 쪽이 준 자리에 읽은 수를 적는다.
        let tell = |count: u32| unsafe {
            if !read.is_null() {
                *read = count;
            }
        };
        tell(0);
        if buffer.is_null() {
            return STG_E_INVALIDPOINTER;
        }
        let shared = &self.shared;
        if shared.canceled.load(Ordering::SeqCst) {
            return E_ABORT;
        }
        let mut state = Shared::lock(&self.state);
        #[cfg(test)]
        tests::READ_APARTMENTS.lock().unwrap().push(tests::apartment());
        // SAFETY: 부르는 쪽이 준 `length` 바이트의 자리다.
        let out = unsafe { std::slice::from_raw_parts_mut(buffer as *mut u8, length as usize) };
        *Shared::lock(&shared.current) = self.key.clone();
        let mut filled = 0usize;
        // 끝까지 읽은 뒤이거나, 아직 받지 않았는데 자리가 이미 끝이면(빈 객체 포함) 요청을 보내지 않는다.
        let mut ended = state.eof || (state.reader.is_none() && state.pos >= self.size);
        while filled < out.len() && !ended {
            if shared.canceled.load(Ordering::SeqCst) {
                return E_ABORT;
            }
            if state.reader.is_none() {
                match self.open(state.pos) {
                    Ok(reader) => state.reader = Some(reader),
                    Err(why) => {
                        shared.fail(&self.key, &why);
                        return STG_E_READFAULT;
                    }
                }
            }
            let reader = state.reader.as_mut().expect("방금 열었다");
            match reader.read(&mut out[filled..]) {
                Ok(0) => ended = true,
                Ok(count) => {
                    filled += count;
                    state.pos += count as u64;
                    shared.bytes.fetch_add(count as u64, Ordering::SeqCst);
                }
                Err(err) if err.kind() == std::io::ErrorKind::Interrupted => {}
                Err(err) => {
                    state.reader = None;
                    shared.fail(&self.key, &format!("다운로드하는 중에 연결이 끊겼습니다: {err}"));
                    return STG_E_READFAULT;
                }
            }
        }
        tell(filled as u32);
        if ended {
            state.reader = None;
            state.eof = true;
            self.done(&mut state);
            if filled < out.len() {
                return S_FALSE;
            }
        }
        S_OK
    }

    fn Write(&self, _buffer: *const c_void, _length: u32, _written: *mut u32) -> HRESULT {
        STG_E_ACCESSDENIED
    }
}

impl IStream_Impl for Stream_Impl {
    fn Seek(&self, distance: i64, origin: STREAM_SEEK, moved: *mut u64) -> windows::core::Result<()> {
        let mut state = Shared::lock(&self.state);
        let base: i128 = match origin {
            STREAM_SEEK_SET => 0,
            STREAM_SEEK_CUR => state.pos as i128,
            STREAM_SEEK_END => self.size as i128,
            _ => return Err(STG_E_INVALIDFUNCTION.into()),
        };
        let target = base + distance as i128;
        if !(0..=u64::MAX as i128).contains(&target) {
            return Err(STG_E_INVALIDFUNCTION.into());
        }
        let target = target as u64;
        if target != state.pos {
            // 다음에 읽을 때 그 자리부터 다시 받는다.
            state.reader = None;
            state.eof = false;
            state.pos = target;
        }
        // SAFETY: 부르는 쪽이 준 자리에 쓴다.
        unsafe {
            if !moved.is_null() {
                *moved = target;
            }
        }
        Ok(())
    }

    fn SetSize(&self, _size: u64) -> windows::core::Result<()> {
        Err(STG_E_INVALIDFUNCTION.into())
    }

    fn CopyTo(&self, _to: Ref<IStream>, _length: u64, _read: *mut u64, _written: *mut u64) -> windows::core::Result<()> {
        Err(STG_E_INVALIDFUNCTION.into())
    }

    fn Commit(&self, _flags: &STGC) -> windows::core::Result<()> {
        Ok(())
    }

    fn Revert(&self) -> windows::core::Result<()> {
        Ok(())
    }

    fn LockRegion(&self, _offset: u64, _length: u64, _kind: &LOCKTYPE) -> windows::core::Result<()> {
        Err(STG_E_INVALIDFUNCTION.into())
    }

    fn UnlockRegion(&self, _offset: u64, _length: u64, _kind: u32) -> windows::core::Result<()> {
        Err(STG_E_INVALIDFUNCTION.into())
    }

    fn Stat(&self, stat: *mut STATSTG, _flag: &STATFLAG) -> windows::core::Result<()> {
        // SAFETY: 부르는 쪽이 준 자리에 쓴다(이름은 주지 않는다).
        let Some(stat) = (unsafe { stat.as_mut() }) else { return Err(STG_E_INVALIDPOINTER.into()) };
        *stat = STATSTG { r#type: STGTY_STREAM.0 as u32, cbSize: self.size, ..Default::default() };
        Ok(())
    }

    fn Clone(&self) -> windows::core::Result<IStream> {
        Err(E_NOTIMPL.into())
    }
}

// ───────────────────────── 끌기 ─────────────────────────

/// 끌기를 놓을 곳을 정한다: Esc면 그만두고, 단추를 떼면 놓는다. Cypher 창 위에서 떼면 놓지 않는다.
#[implement(IDropSource, Agile = false)]
struct DropSource {
    shared: Arc<Shared>,
}

impl IDropSource_Impl for DropSource_Impl {
    fn QueryContinueDrag(&self, escape: BOOL, keys: MODIFIERKEYS_FLAGS) -> HRESULT {
        if escape.as_bool() {
            return DRAGDROP_S_CANCEL;
        }
        if keys.0 & MK_LBUTTON.0 != 0 || primary_button_down() {
            return S_OK;
        }
        if over_own_window() {
            return DRAGDROP_S_CANCEL;
        }
        // 놓는다: 이제부터 놓는 쪽이 파일 목록을 물으면 다 읽을 때까지 기다린다.
        self.shared.dropping.store(true, Ordering::SeqCst);
        self.shared.changed.notify_all();
        DRAGDROP_S_DROP
    }

    fn GiveFeedback(&self, _effect: DROPEFFECT) -> HRESULT {
        DRAGDROP_S_USEDEFAULTCURSORS
    }
}

/// 마우스의 주 단추를 실제로 누르고 있는지. OLE가 넘겨주는 단추 상태는 이 스레드가 받은 입력으로 셈하는데, 끌기를 시작한
/// 누르기는 웹뷰(다른 프로세스)가 받았으므로 창이 막 활성화된 때 등에는 단추를 뗀 것으로 보일 수 있다(그러면 끌기가 바로 끝난다).
/// 그래서 장치의 상태도 본다(왼손잡이 설정이면 오른쪽 단추).
fn primary_button_down() -> bool {
    // SAFETY: 시스템 설정과 단추 상태를 묻기만 한다.
    unsafe {
        let key = if GetSystemMetrics(SM_SWAPBUTTON) != 0 { VK_RBUTTON } else { VK_LBUTTON };
        (GetAsyncKeyState(i32::from(key.0)) as u16) & 0x8000 != 0
    }
}

/// 마우스가 Cypher의 창(본창과 그 안의 웹뷰, 사이트 창) 위에 있는지.
fn over_own_window() -> bool {
    // SAFETY: 창 핸들을 묻기만 한다.
    unsafe {
        let mut point = POINT::default();
        if GetCursorPos(&mut point).is_err() {
            return false;
        }
        let window = WindowFromPoint(point);
        if window.is_invalid() {
            return false;
        }
        // 웹뷰의 창은 웹뷰 프로세스의 것이지만 맨 위 창은 우리 것이다.
        let root = GetAncestor(window, GA_ROOT);
        let mut pid = 0u32;
        GetWindowThreadProcessId(if root.is_invalid() { window } else { root }, Some(&mut pid));
        pid == GetCurrentProcessId()
    }
}

/// MTA를 프로그램이 끝날 때까지 살려 둔다(데이터 객체와 스트림이 MTA에 산다).
fn keep_mta() {
    static KEPT: OnceLock<()> = OnceLock::new();
    KEPT.get_or_init(|| {
        // SAFETY: 쿠키는 일부러 돌려주지 않는다(프로그램이 끝날 때까지 MTA를 둔다).
        if let Ok(cookie) = unsafe { CoIncrementMTAUsage() } {
            let _ = cookie;
        }
    });
}

/// 데이터 객체를 MTA에서 만들어 이 스레드(STA)에서 쓸 대리자를 받는다.
fn data_object_in_mta(shared: Arc<Shared>) -> windows::core::Result<IDataObject> {
    let (sender, receiver) = mpsc::channel::<Result<usize, HRESULT>>();
    std::thread::spawn(move || {
        // SAFETY: 이 스레드를 MTA에 넣고, 만든 객체를 다른 스레드로 넘길 꾸러미(스트림)로 만든다.
        let entered = unsafe { CoInitializeEx(None, COINIT_MULTITHREADED) };
        keep_mta();
        let made = (|| -> windows::core::Result<usize> {
            let object: IDataObject = DataObject { shared }.into();
            let packed = unsafe { CoMarshalInterThreadInterfaceInStream(&IDataObject::IID, &object)? };
            Ok(packed.into_raw() as usize)
        })();
        let _ = sender.send(made.map_err(|e| e.code()));
        if entered.is_ok() {
            // SAFETY: 위에서 들어간 만큼 나온다(MTA는 keep_mta가 살려 둔다).
            unsafe { CoUninitialize() };
        }
    });
    let raw = receiver.recv().map_err(|_| windows::core::Error::from(E_FAIL))?.map_err(windows::core::Error::from)?;
    // SAFETY: 위에서 넘긴 꾸러미 하나를 받아 푼다. 푸는 함수가 꾸러미를 놓으므로 여기서 다시 놓지 않는다.
    unsafe {
        let packed = IStream::from_raw(raw as *mut c_void);
        let result = CoGetInterfaceAndReleaseStream::<_, IDataObject>(&packed);
        std::mem::forget(packed);
        result
    }
}

/// 끌기를 한다(본창의 줄에서). 놓았으면 참.
fn drag(shared: &Arc<Shared>) -> Result<bool, String> {
    // SAFETY: 본창의 줄(STA)에서 OLE 끌기를 한다. 이미 초기화돼 있으면 횟수만 는다.
    unsafe {
        let _ = OleInitialize(None);
        let data = data_object_in_mta(shared.clone()).map_err(|e| format!("끌어다 놓기를 시작하지 못했습니다: {}", e.message()))?;
        let source: IDropSource = DropSource { shared: shared.clone() }.into();
        // 끌기를 시작한 누르기를 받은 웹뷰의 창(웹뷰 프로세스의 것, 입력 상태는 본창의 줄과 같이 씀)이 마우스를 잡고 있다.
        // 그대로 두면 OLE의 끌기 창이 마우스 움직임을 받지 못해 커서가 다른 창으로 가도 놓을 곳이 바뀌지 않고, 놓아도 취소된다.
        // 그래서 끌기 전에 놓아 준다(웹뷰는 누르기를 놓친 것으로 보고 제 끌기·선택을 그만둔다).
        if !GetCapture().is_invalid() {
            let _ = ReleaseCapture();
        }
        let mut effect = DROPEFFECT_NONE;
        let result = DoDragDrop(&data, &source, DROPEFFECT_COPY, &mut effect);
        if result == DRAGDROP_S_DROP {
            Ok(effect.0 & DROPEFFECT_COPY.0 != 0 || shared.in_op.load(Ordering::SeqCst))
        } else if result == DRAGDROP_S_CANCEL {
            Ok(false)
        } else {
            Err(format!("끌어다 놓지 못했습니다(0x{:08X}).", result.0 as u32))
        }
    }
}

/// 화면에 알리는 끌기의 끝.
#[derive(Clone, Serialize)]
struct DragEnd {
    handle: u32,
    dropped: bool,
    error: String,
}

/// 끌기를 시작한다: 목록 읽기를 뒤에서 시작하고, 본창의 줄에서 끌기를 한다. 놓였으면 작업 줄에 "탐색기로 다운로드"를 올린다.
/// 끌기가 끝나면(놓았든 그만뒀든) 화면에 `s3-drag`로 알린다.
pub(super) fn start(app: AppHandle, handle: u32, client: Arc<Client>, bucket: String, base: String, items: Vec<Item>) -> Result<(), String> {
    let shared = Shared::new(client, handle, bucket, base, items);
    let lister = shared.clone();
    std::thread::spawn(move || lister.list());
    let main = app.clone();
    app.run_on_main_thread(move || {
        let result = drag(&shared);
        let dropped = matches!(result, Ok(true));
        if dropped {
            // 비동기로 받지 않는 놓는 쪽은 놓는 동안(DoDragDrop 안에서) 다 받았다.
            if !shared.in_op.load(Ordering::SeqCst) {
                shared.finish(End::Done);
            }
            track(main.clone(), handle, shared.clone());
        } else {
            shared.cancel();
        }
        let error = match result {
            Err(why) => why,
            // 놓았지만 놓는 쪽이 받지 못했다: 목록을 읽지 못했으면 그 까닭을 알린다.
            Ok(false) if shared.dropping.load(Ordering::SeqCst) => match Shared::lock(&shared.listing).as_ref() {
                Some(Err(why)) => why.clone(),
                _ => String::new(),
            },
            Ok(_) => String::new(),
        };
        let _ = main.emit_to("main", "s3-drag", DragEnd { handle, dropped, error });
    })
    .map_err(|e| e.to_string())
}

/// 놓은 뒤 탐색기가 받는 동안의 진행을 S3 화면의 작업 줄에 보인다. 작업을 취소하면 남은 내용을 주지 않는다.
fn track(app: AppHandle, handle: u32, shared: Arc<Shared>) {
    start_job(handle, "탐색기로 다운로드", sink_of(app), move |run| {
        // 화면이 시작하지 않은 작업이다: 화면은 이것을 보고 끝나면 스스로 정리한다.
        run.event.detached = true;
        loop {
            if run.canceled() {
                shared.cancel();
                return Err(CANCELED.into());
            }
            {
                let listing = Shared::lock(&shared.listing);
                if let Some(Ok(entries)) = listing.as_ref() {
                    let files: Vec<&Entry> = entries.iter().filter(|entry| !entry.folder).collect();
                    run.event.total = files.len() as u64;
                    run.event.bytes_total = files.iter().map(|entry| entry.size).sum();
                }
            }
            run.event.bytes = shared.bytes.load(Ordering::SeqCst);
            run.event.done = shared.files.load(Ordering::SeqCst);
            run.event.succeeded = run.event.done; // 받아 간 파일 수(실패는 아래에서 따로 적는다)
            run.event.current = Shared::lock(&shared.current).clone();
            for (key, why) in std::mem::take(&mut *Shared::lock(&shared.failures)) {
                run.note(&key, &why);
            }
            let end = Shared::lock(&shared.end).clone();
            let listing_error = match Shared::lock(&shared.listing).as_ref() {
                Some(Err(why)) => Some(why.clone()),
                _ => None,
            };
            let released = shared.released.load(Ordering::SeqCst);
            let settled = released && !shared.in_op.load(Ordering::SeqCst);
            // 끝났다는 알림(EndOperation)은 이 객체로만 온다. 받는 중이라던 탐색기가 알리지 않고 객체를 놓았으면(탐색기가 죽거나
            // 다시 시작됨) 그 알림은 영영 오지 않는다: 남은 일을 거두고 끝낸다(그러지 않으면 이 작업이 취소할 때까지 계속 돈다).
            if end.is_none() && released && !settled {
                shared.cancel();
                return Err(listing_error.unwrap_or_else(|| "탐색기가 복사를 완료하지 않고 종료되었습니다.".into()));
            }
            let finished = matches!(end, Some(End::Done)) || (end.is_none() && settled);
            match end {
                _ if finished => {
                    if let Some(why) = listing_error {
                        return Err(why);
                    }
                    // 받는 쪽이 다 받았다: 남은 수를 맞춘다(건너뛴 것은 탐색기가 물어 정했다).
                    run.event.changed = run.event.done > 0;
                    return Ok(());
                }
                Some(End::Canceled) => {
                    run.job.cancel.store(true, Ordering::SeqCst);
                    return Err(CANCELED.into());
                }
                Some(End::Failed(why)) => return Err(listing_error.unwrap_or(why)),
                _ => {}
            }
            run.tick();
            let listing = Shared::lock(&shared.listing);
            let _ = shared.changed.wait_timeout(listing, TICK).unwrap_or_else(|e| e.into_inner());
        }
    });
}

#[cfg(test)]
mod tests {
    use super::super::fake::{Fake, ACCESS, SECRET};
    use super::*;
    use cypher_core::s3::{Endpoint, Signature};

    /// 내용을 읽은 스레드의 아파트 종류(시험: 놓는 쪽의 STA가 아니라 MTA에서 읽는지 본다).
    pub(super) static READ_APARTMENTS: Mutex<Vec<i32>> = Mutex::new(Vec::new());

    pub(super) fn apartment() -> i32 {
        use windows::Win32::System::Com::{CoGetApartmentType, APTTYPE, APTTYPEQUALIFIER};
        let (mut kind, mut qualifier) = (APTTYPE(-1), APTTYPEQUALIFIER(0));
        // SAFETY: 이 스레드의 아파트 종류를 묻기만 한다.
        let _ = unsafe { CoGetApartmentType(&mut kind, &mut qualifier) };
        kind.0
    }

    fn remote(key: &str, size: u64) -> Remote {
        Remote { key: key.into(), size }
    }

    fn names(entries: &[Entry]) -> Vec<(String, bool)> {
        entries.iter().map(|entry| (String::from_utf16_lossy(&entry.name), entry.folder)).collect()
    }

    #[test]
    fn 놓을_것은_보던_폴더_아래_경로대로_펴고_위_폴더를_먼저_적는다() {
        let mut skipped = Vec::new();
        let long = format!("logs/{}.txt", "가".repeat(300));
        let entries = entries_of(
            vec![remote("logs/a.txt", 1), remote("logs/sub/", 0), remote("logs/sub/deep/b.txt", 2), remote("logs/A.txt", 3), remote(&long, 1), remote("logs/c?.txt", 1)],
            "logs/",
            &mut skipped,
        )
        .unwrap();
        assert_eq!(
            names(&entries),
            vec![
                ("a.txt".into(), false),
                ("sub".into(), true),
                ("sub\\deep".into(), true),
                ("sub\\deep\\b.txt".into(), false),
                ("A (2).txt".into(), false),
                ("c_.txt".into(), false),
            ]
        );
        assert_eq!(skipped.len(), 1, "너무 긴 경로는 빼고 알린다");
        let bytes = descriptor_bytes(&entries);
        assert_eq!(u32::from_ne_bytes(bytes[..4].try_into().unwrap()), 6);
        assert_eq!(bytes.len(), std::mem::offset_of!(FILEGROUPDESCRIPTORW, fgd) + 6 * std::mem::size_of::<FILEDESCRIPTORW>());
    }

    /// 실제 셸(탐색기의 폴더 놓기 처리)에 놓아 본다. 진행 창이 잠깐 뜰 수 있어 직접 돌릴 때만 한다:
    /// `cargo test -p cypher -- --ignored 탐색기_폴더에`
    #[test]
    #[ignore]
    fn 탐색기_폴더에_놓으면_그_자리에_내려받는다() {
        use windows::core::HSTRING;
        use windows::Win32::Foundation::POINTL;
        use windows::Win32::System::Ole::IDropTarget;
        use windows::Win32::UI::Shell::{IShellItem, SHCreateItemFromParsingName, BHID_SFUIObject};
        use windows::Win32::UI::WindowsAndMessaging::{DispatchMessageW, PeekMessageW, TranslateMessage, MSG, PM_REMOVE};

        let fake = Fake::start();
        fake.put("logs", "2024/한글 파일.txt", "안녕하세요".as_bytes());
        fake.put("logs", "2024/sub/b.bin", &vec![7u8; 300_000]);
        fake.put("logs", "2024/empty.txt", b"");
        fake.put("logs", "top.txt", b"top");
        let endpoint = Endpoint::parse(&format!("http://127.0.0.1:{}", fake.port), true).unwrap();
        let client = Arc::new(Client::for_test(endpoint, Signature::V4, ACCESS, SECRET));
        let dir = std::env::current_exe().unwrap().parent().unwrap().join("test-files").join("s3-drag-drop");
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();

        let items = vec![Item { key: "2024/".into(), size: 0 }, Item { key: "top.txt".into(), size: 3 }];
        let shared = Shared::new(client, 0, "logs".into(), String::new(), items);
        let lister = shared.clone();
        std::thread::spawn(move || lister.list());
        // SAFETY: 이 시험 스레드를 STA로 두고 셸의 놓기 처리를 부른다.
        unsafe {
            let _ = OleInitialize(None);
            let data = data_object_in_mta(shared.clone()).unwrap();
            let item: IShellItem = SHCreateItemFromParsingName(&HSTRING::from(dir.as_os_str()), None::<&IBindCtx>).unwrap();
            let target: IDropTarget = item.BindToHandler(None::<&IBindCtx>, &BHID_SFUIObject).unwrap();
            let mut effect = DROPEFFECT_COPY;
            target.DragEnter(&data, MK_LBUTTON, POINTL::default(), &mut effect).unwrap();
            assert!(effect.0 & DROPEFFECT_COPY.0 != 0, "놓기를 받아야 한다");
            let mut effect = DROPEFFECT_COPY;
            shared.dropping.store(true, Ordering::SeqCst);
            target.Drop(&data, MODIFIERKEYS_FLAGS(0), POINTL::default(), &mut effect).unwrap();
            drop(data);
            let started = Instant::now();
            let wanted = dir.join("2024").join("sub").join("b.bin");
            while started.elapsed().as_secs() < 30 {
                let mut message = MSG::default();
                while PeekMessageW(&mut message, None, 0, 0, PM_REMOVE).as_bool() {
                    let _ = TranslateMessage(&message);
                    DispatchMessageW(&message);
                }
                let ended = shared.end.lock().unwrap().is_some() || (!shared.in_op.load(Ordering::SeqCst) && shared.files.load(Ordering::SeqCst) >= 3);
                if ended && std::fs::metadata(&wanted).map(|m| m.len() == 300_000).unwrap_or(false) {
                    break;
                }
                std::thread::sleep(std::time::Duration::from_millis(50));
            }
        }
        assert_eq!(std::fs::read_to_string(dir.join("2024").join("한글 파일.txt")).unwrap(), "안녕하세요");
        assert_eq!(std::fs::read(dir.join("2024").join("sub").join("b.bin")).unwrap(), vec![7u8; 300_000]);
        assert_eq!(std::fs::read(dir.join("2024").join("empty.txt")).unwrap(), b"");
        assert_eq!(std::fs::read_to_string(dir.join("top.txt")).unwrap(), "top");
        assert!(shared.failures.lock().unwrap().is_empty());
        // 데이터 객체가 민첩(agile)하지 않아 대리자로 넘어갔다: 내용은 놓는 쪽(이 STA 스레드)이 아니라 MTA에서 읽었다.
        let kinds = READ_APARTMENTS.lock().unwrap().clone();
        assert!(!kinds.is_empty() && kinds.iter().all(|kind| *kind == windows::Win32::System::Com::APTTYPE_MTA.0), "MTA가 아닌 곳에서 읽었다: {kinds:?}");
        let _ = std::fs::remove_dir_all(&dir);
    }
}
