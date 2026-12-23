//! Native DSD only. ASIO uses the Windows x64 COM ABI, with the driver's CLSID as IID.
use std::cell::UnsafeCell;
use std::ffi::c_void;
use std::io::{Error, ErrorKind, Result};
use std::os::windows::io::{AsRawHandle, FromRawHandle, OwnedHandle};
use std::ptr::{self, null_mut};
use std::sync::atomic::Ordering::{Acquire, Relaxed, Release, SeqCst};
use std::sync::atomic::{AtomicBool, AtomicPtr, AtomicU32, AtomicUsize};
use std::sync::{mpsc, Arc};
use std::thread::{self, JoinHandle};
use std::time::{Duration, Instant};
use windows::core::{w, GUID, HRESULT, PCWSTR, PWSTR};
use windows::Win32::Foundation::{ERROR_SUCCESS, HANDLE, WAIT_OBJECT_0};
use windows::Win32::System::Com::{
    CLSIDFromString, CoInitializeEx, CoUninitialize, CLSCTX_INPROC_SERVER, COINIT_APARTMENTTHREADED,
};
use windows::Win32::System::Registry::{
    RegCloseKey, RegEnumKeyExW, RegGetValueW, RegOpenKeyExW, HKEY, HKEY_LOCAL_MACHINE, KEY_READ,
    RRF_RT_REG_SZ,
};
use windows::Win32::System::Threading::{
    CreateEventW, SetEvent, WaitOnAddress, WakeByAddressSingle, INFINITE,
};
use windows::Win32::UI::WindowsAndMessaging::{
    DispatchMessageW, GetDesktopWindow, MsgWaitForMultipleObjects, PeekMessageW, TranslateMessage,
    MSG, PM_REMOVE, QS_ALLINPUT,
};

pub(super) fn drivers() -> Vec<String> {
    registered().into_iter().map(|(name, _)| name).collect()
}

// Only resolve names enumerated under HKLM; never take a DLL path, subkey or IID from the UI.
fn registered() -> Vec<(String, GUID)> {
    let mut entries = Vec::new();
    unsafe {
        let mut key = HKEY::default();
        if RegOpenKeyExW(HKEY_LOCAL_MACHINE, w!("SOFTWARE\\ASIO"), None, KEY_READ, &mut key)
            != ERROR_SUCCESS
        {
            return entries;
        }
        for index in 0.. {
            let mut name = [0u16; 256];
            let mut len = name.len() as u32;
            if RegEnumKeyExW(key, index, Some(PWSTR(name.as_mut_ptr())), &mut len, None, None, None, None)
                != ERROR_SUCCESS
            {
                break;
            }
            let mut id = [0u16; 39];
            let mut bytes = size_of_val(&id) as u32;
            if RegGetValueW(
                key, PCWSTR(name.as_ptr()), w!("CLSID"), RRF_RT_REG_SZ, None,
                Some(id.as_mut_ptr().cast()), Some(&mut bytes),
            ) == ERROR_SUCCESS && id[0] == b'{' as u16 && id[37] == b'}' as u16
            {
                if let (Ok(name), Ok(clsid)) = (
                    String::from_utf16(&name[..len as usize]),
                    CLSIDFromString(PCWSTR(id.as_ptr())),
                ) {
                    entries.push((name, clsid));
                }
            }
        }
        let _ = RegCloseKey(key);
    }
    entries
}

// A dynamic IID cannot be expressed by windows::core::Interface's associated const.
type Driver = *mut *const Methods;
#[link(name = "ole32")]
unsafe extern "system" {
    fn CoCreateInstance(
        class: *const GUID, outer: *mut c_void, context: u32, iid: *const GUID, out: *mut Driver,
    ) -> HRESULT;
}

#[repr(C)]
struct Methods {
    _query_add_ref: [usize; 2],
    release: unsafe extern "system" fn(Driver) -> u32,
    init: unsafe extern "system" fn(Driver, *mut c_void) -> i32,
    _description: [usize; 3],
    start: unsafe extern "system" fn(Driver) -> i32,
    stop: unsafe extern "system" fn(Driver) -> i32,
    channels: unsafe extern "system" fn(Driver, *mut i32, *mut i32) -> i32,
    latencies: unsafe extern "system" fn(Driver, *mut i32, *mut i32) -> i32,
    buffer_size: unsafe extern "system" fn(Driver, *mut i32, *mut i32, *mut i32, *mut i32) -> i32,
    can_rate: unsafe extern "system" fn(Driver, f64) -> i32,
    get_rate: unsafe extern "system" fn(Driver, *mut f64) -> i32,
    set_rate: unsafe extern "system" fn(Driver, f64) -> i32,
    _clocks_position: [usize; 3],
    channel_info: unsafe extern "system" fn(Driver, *mut ChannelInfo) -> i32,
    create: unsafe extern "system" fn(Driver, *mut Buffer, i32, i32, *const Callbacks) -> i32,
    dispose: unsafe extern "system" fn(Driver) -> i32,
    _panel: usize,
    future: unsafe extern "system" fn(Driver, i32, *mut IoFormat) -> i32,
    output_ready: unsafe extern "system" fn(Driver) -> i32,
}

#[repr(C)]
struct IoFormat {
    kind: i32,
    reserved: [u8; 508],
}

#[repr(C)]
#[derive(Default)]
struct ChannelInfo {
    channel: i32,
    input: i32,
    active: i32,
    group: i32,
    kind: i32,
    name: [u8; 32],
}

#[repr(C)]
struct Buffer {
    input: i32,
    channel: i32,
    halves: [*mut u8; 2],
}

#[repr(C)]
struct Callbacks {
    switch: extern "C" fn(i32, i32),
    rate_changed: extern "C" fn(f64),
    message: extern "C" fn(i32, i32, *mut c_void, *mut f64) -> i32,
    switch_time: extern "C" fn(*mut c_void, i32, i32) -> *mut c_void,
}

#[cfg(target_pointer_width = "64")]
const _: () = {
    assert!(size_of::<Methods>() == 24 * 8 && std::mem::offset_of!(Methods, future) == 22 * 8);
    assert!(size_of::<ChannelInfo>() == 52 && size_of::<Buffer>() == 24);
    assert!(size_of::<IoFormat>() == 512 && size_of::<Callbacks>() == 32);
};

const SET_FORMAT: i32 = 0x23111961;
const GET_FORMAT: i32 = 0x23111983;
const DSD: i32 = 1;
const SILENCE: u8 = 0x69;

fn check(code: i32, operation: &str) -> Result<()> {
    if code == 0 {
        Ok(())
    } else {
        Err(Error::other(format!("ASIO {operation}失败（{code}）")))
    }
}

// ASIO has no callback context. One owner covers activation through final COM release.
static CLAIMED: AtomicBool = AtomicBool::new(false);
static DISPOSE_FAILED: AtomicBool = AtomicBool::new(false);
static FAILED: AtomicBool = AtomicBool::new(false);
static RATE: AtomicU32 = AtomicU32::new(0);
static ACTIVE: AtomicPtr<Renderer> = AtomicPtr::new(null_mut());
static RENDERING: AtomicBool = AtomicBool::new(false);
static CALLBACKS: Callbacks = Callbacks { switch, rate_changed, message, switch_time };

extern "C" fn message(selector: i32, value: i32, _: *mut c_void, _: *mut f64) -> i32 {
    match selector {
        1 => i32::from(matches!(value, 2..=6)),
        2 => 2,
        // A reset, buffer, sync or latency change invalidates the negotiated stream.
        3..=6 => {
            FAILED.store(true, Release);
            1
        }
        _ => 0,
    }
}

extern "C" fn rate_changed(rate: f64) {
    if rate != f64::from(RATE.load(Acquire)) {
        FAILED.store(true, Release);
    }
}

extern "C" fn switch_time(_: *mut c_void, index: i32, direct: i32) -> *mut c_void {
    switch(index, direct);
    null_mut()
}

extern "C" fn switch(index: i32, _: i32) {
    // Claim before loading ACTIVE: teardown unpublishes first, then waits for this reader.
    if RENDERING.swap(true, SeqCst) {
        FAILED.store(true, Release);
        return;
    }
    if let Some(renderer) = unsafe { ACTIVE.load(SeqCst).as_ref() } {
        if matches!(index, 0 | 1) {
            renderer.render(index as usize);
        } else {
            FAILED.store(true, Release);
        }
    }
    RENDERING.store(false, SeqCst);
}

enum Packing {
    Lsb1,
    Msb1,
}

struct Channel {
    halves: [*mut u8; 2],
    packing: Packing,
}

struct Renderer {
    channels: Vec<Channel>,
    silence: Box<[u8]>,
    post: Option<Driver>,
    queue: Arc<Queue>,
}

impl Renderer {
    fn fill(&self, index: usize, data: &[u8]) {
        for (channel, src) in self.channels.iter().zip(data.chunks_exact(self.queue.bytes)) {
            // Buffer sizes are in one-bit samples, not bytes. Only the current half is writable.
            let dst = channel.halves[index];
            unsafe {
                match channel.packing {
                    Packing::Msb1 => ptr::copy_nonoverlapping(src.as_ptr(), dst, src.len()),
                    Packing::Lsb1 => {
                        for (i, b) in src.iter().enumerate() {
                            dst.add(i).write(b.reverse_bits());
                        }
                    }
                }
            }
        }
    }

    fn render(&self, index: usize) {
        let q = &self.queue;
        let read = q.read.load(Relaxed);
        if q.discard.load(Acquire) {
            q.read.store(q.written.load(Acquire), Release);
            q.discard.store(false, Release);
            self.fill(index, &self.silence);
        } else if !FAILED.load(Acquire) && q.primed.load(Acquire) && read != q.written.load(Acquire) {
            let slot = &q.slots[read % q.slots.len()];
            self.fill(index, unsafe { &*slot.get() });
            q.read.store(read.wrapping_add(1), Release);
        } else {
            self.fill(index, &self.silence);
        }
        if let Some(driver) = self.post {
            if unsafe { ((**driver).output_ready)(driver) } != 0 {
                FAILED.store(true, Release);
            }
        }
        q.ticks.fetch_add(1, Release);
        unsafe { WakeByAddressSingle(q.ticks.as_ptr().cast()) };
    }
}

struct Queue {
    bytes: usize,
    channels: usize,
    tail: usize,
    latency_bits: u64,
    slots: Box<[UnsafeCell<Box<[u8]>>]>,
    written: AtomicUsize,
    read: AtomicUsize,
    primed: AtomicBool,
    discard: AtomicBool,
    ticks: AtomicUsize,
    stop: OwnedHandle,
}

// Single producer (&mut Output), single consumer (RENDERING). Release/acquire publishes a
// whole planar slot via written and gives it back via read, never a partial or borrowed block.
unsafe impl Sync for Queue {}

impl Queue {
    fn wait(&self, ready: impl Fn() -> bool) -> Result<()> {
        loop {
            let tick = self.ticks.load(Acquire);
            if FAILED.load(Acquire) {
                return Err(Error::other("ASIO 设备已断开或配置已更改，请重新播放"));
            }
            if ready() {
                return Ok(());
            }
            unsafe {
                WaitOnAddress(
                    self.ticks.as_ptr().cast(), ptr::from_ref(&tick).cast(), size_of::<usize>(), Some(2000),
                )
            }
            .map_err(|_| Error::new(ErrorKind::TimedOut, "ASIO 未收到音频回调，请检查设备"))?;
        }
    }

    fn finish(&self) -> Result<()> {
        self.wait(|| !self.discard.load(Acquire) && self.read.load(Acquire) == self.written.load(Relaxed))?;
        // Dequeuing means submitted, not heard. Allow the current period plus output latency.
        let mark = self.ticks.load(Acquire);
        self.wait(|| self.ticks.load(Acquire).wrapping_sub(mark) > self.tail)
    }
}

struct Session {
    driver: Driver,
    restore: Option<(i32, f64)>,
    buffers: Vec<Buffer>,
    created: bool,
    renderer: Option<Box<Renderer>>,
}

impl Session {
    fn format(&self, selector: i32, kind: i32) -> Result<i32> {
        let mut format = IoFormat { kind, reserved: [0; 508] };
        let code = unsafe { ((**self.driver).future)(self.driver, selector, &mut format) };
        // ASIOFuture's distinct success code; some drivers use the ordinary ASIO OK value.
        if !matches!(code, 0x3f4847a0 | 0) || !matches!(format.kind, 0 | DSD)
            || (selector == SET_FORMAT && format.kind != kind)
        {
            return Err(Error::other(format!("ASIO 驱动不支持原生 DSD 格式切换（{code}）")));
        }
        Ok(format.kind)
    }

    fn rate(&self) -> Result<f64> {
        let mut rate = 0.0;
        let code = unsafe { ((**self.driver).get_rate)(self.driver, &mut rate) };
        // ASE_NoClock can be temporary when the DAC is idle or relocking after a rate change.
        if code == -995 {
            return Ok(0.0);
        }
        check(code, "读取采样率")?;
        Ok(rate)
    }

    fn start(&mut self, rate: u32, channels: u16) -> Result<Arc<Queue>> {
        let d = self.driver;
        // The server is an in-process IASIO object; all control calls stay on its STA.
        let v = unsafe { &**d };
        if unsafe { (v.init)(d, GetDesktopWindow().0) } != 1 {
            return Err(Error::other("ASIO 初始化失败，请检查设备连接和占用情况"));
        }
        self.restore = Some((self.format(GET_FORMAT, -1)?, self.rate()?));
        self.format(SET_FORMAT, DSD)?;
        if self.format(GET_FORMAT, -1)? != DSD {
            return Err(Error::other("ASIO 驱动未进入原生 DSD 模式"));
        }
        let hz = f64::from(rate);
        let support = unsafe { (v.can_rate)(d, hz) };
        if support != 0 {
            return Err(Error::other(format!("ASIO 不支持原生 DSD {rate} Hz（{support}）")));
        }
        check(unsafe { (v.set_rate)(d, hz) }, "设置 DSD 采样率")?;
        let deadline = Instant::now() + Duration::from_secs(1);
        while self.rate()? != hz {
            if Instant::now() >= deadline {
                return Err(Error::other(format!("ASIO 未切换到原生 DSD {rate} Hz")));
            }
            thread::sleep(Duration::from_millis(10));
        }
        let (mut inputs, mut outputs) = (0, 0);
        check(unsafe { (v.channels)(d, &mut inputs, &mut outputs) }, "读取声道数")?;
        if outputs < i32::from(channels) {
            return Err(Error::other(format!("ASIO 原生 DSD 需要 {channels} 个输出声道，设备仅有 {outputs} 个")));
        }
        let (mut min, mut max, mut frames, mut step) = (0, 0, 0, 0);
        check(unsafe { (v.buffer_size)(d, &mut min, &mut max, &mut frames, &mut step) }, "读取缓冲大小")?;
        if frames <= 0 || frames % 8 != 0 || !(min..=max).contains(&frames) || frames as u32 > rate {
            return Err(Error::other("ASIO 原生 DSD 缓冲大小无效"));
        }
        let bytes = frames as usize / 8;
        let block = bytes * usize::from(channels);
        // Roughly 40 ms, with at least four whole driver periods and bounded memory.
        let count = (rate as usize / 25 / frames as usize).clamp(4, 256).next_power_of_two();
        if block > (64 << 20) / count {
            return Err(Error::other("ASIO 原生 DSD 缓冲过大"));
        }
        self.buffers = (0..i32::from(channels))
            .map(|channel| Buffer { input: 0, channel, halves: [null_mut(); 2] })
            .collect();
        let post = (unsafe { (v.output_ready)(d) } == 0).then_some(d);
        RATE.store(rate, Release);
        FAILED.store(false, Release);
        check(unsafe { (v.create)(d, self.buffers.as_mut_ptr(), i32::from(channels), frames, &CALLBACKS) }, "创建原生 DSD 缓冲")?;
        self.created = true;
        if self.format(GET_FORMAT, -1)? != DSD || self.rate()? != hz {
            return Err(Error::other("ASIO 原生 DSD 格式或采样率不匹配"));
        }
        let mut targets = Vec::with_capacity(self.buffers.len());
        let mut ranges = Vec::with_capacity(2 * self.buffers.len());
        for (n, buffer) in self.buffers.iter().enumerate() {
            let mut info = ChannelInfo { channel: n as i32, ..Default::default() };
            check(unsafe { (v.channel_info)(d, &mut info) }, "读取声道格式")?;
            if info.input != 0 || info.active == 0 || info.channel != n as i32
                || buffer.input != 0 || buffer.channel != info.channel
            {
                return Err(Error::other("ASIO 原生 DSD 输出声道不匹配"));
            }
            let (packing, size) = match info.kind {
                32 => (Packing::Lsb1, bytes),
                33 => (Packing::Msb1, bytes),
                40 => return Err(Error::other("驱动要求 8 位 DSD，无法直通 1 位音源")),
                kind => return Err(Error::other(format!("ASIO 声道 {} 不是原生 DSD（格式 {kind}）", n + 1))),
            };
            for ptr in buffer.halves {
                if ptr.is_null() || ptr.addr().checked_add(size).is_none() {
                    return Err(Error::other("ASIO 返回了无效的音频缓冲"));
                }
                ranges.push((ptr.addr(), ptr.addr() + size));
            }
            targets.push(Channel { halves: buffer.halves, packing });
        }
        ranges.sort_unstable();
        if ranges.windows(2).any(|pair| pair[0].1 > pair[1].0) {
            return Err(Error::other("ASIO 音频缓冲重叠，无法安全输出"));
        }
        let (mut input, mut latency) = (0, 0);
        check(unsafe { (v.latencies)(d, &mut input, &mut latency) }, "读取输出延迟")?;
        if latency < 0 || latency as u32 > rate {
            return Err(Error::other("ASIO 输出延迟无效"));
        }
        let stop = unsafe { CreateEventW(None, true, false, None) }.map_err(Error::other)?;
        let queue = Arc::new(Queue {
            bytes,
            channels: usize::from(channels),
            tail: 1 + (latency as usize).div_ceil(frames as usize).max(1),
            latency_bits: latency as u64,
            slots: (0..count).map(|_| UnsafeCell::new(vec![0; block].into_boxed_slice())).collect(),
            written: AtomicUsize::new(0),
            read: AtomicUsize::new(0),
            primed: AtomicBool::new(false),
            discard: AtomicBool::new(false),
            ticks: AtomicUsize::new(0),
            stop: unsafe { OwnedHandle::from_raw_handle(stop.0) },
        });
        let renderer = self.renderer.insert(Box::new(Renderer {
            channels: targets,
            silence: vec![SILENCE; block].into_boxed_slice(),
            post,
            queue: queue.clone(),
        }));
        renderer.fill(0, &renderer.silence);
        renderer.fill(1, &renderer.silence);
        ACTIVE.store(ptr::from_ref(&**renderer).cast_mut(), SeqCst);
        check(unsafe { (v.start)(d) }, "启动原生 DSD")?;
        Ok(queue)
    }

    fn serve(id: GUID, rate: u32, channels: u16, ready: &mpsc::SyncSender<Result<Arc<Queue>>>) -> Result<()> {
        let mut driver = null_mut();
        unsafe { CoCreateInstance(&id, null_mut(), CLSCTX_INPROC_SERVER.0, &id, &mut driver) }
            .ok().map_err(|e| Error::other(format!("无法打开 ASIO 驱动：{e}")))?;
        if driver.is_null() {
            return Err(Error::other("ASIO 驱动未返回接口"));
        }
        let mut session = Self { driver, restore: None, buffers: Vec::new(), created: false, renderer: None };
        let queue = session.start(rate, channels)?;
        let stop = HANDLE(queue.stop.as_raw_handle());
        // A timed-out opener drops its receiver. Only this thread may unwind the COM session.
        if ready.send(Ok(queue.clone())).is_ok() {
            let mut msg = MSG::default();
            unsafe {
                loop {
                    let event = MsgWaitForMultipleObjects(Some(&[stop]), false, INFINITE, QS_ALLINPUT);
                    if event == WAIT_OBJECT_0 {
                        break;
                    }
                    if event.0 != WAIT_OBJECT_0.0 + 1 {
                        FAILED.store(true, Release);
                        break;
                    }
                    while PeekMessageW(&mut msg, None, 0, 0, PM_REMOVE).as_bool() {
                        let _ = TranslateMessage(&msg);
                        DispatchMessageW(&msg);
                    }
                }
            }
        }
        Ok(())
    }
}

impl Drop for Session {
    fn drop(&mut self) {
        let d = self.driver;
        unsafe {
            let v = &**d;
            if self.renderer.is_some() {
                FAILED.store(true, Release);
                (v.stop)(d);
                ACTIVE.store(null_mut(), SeqCst);
                while RENDERING.load(SeqCst) {
                    thread::yield_now();
                }
            }
            if self.created && (v.dispose)(d) != 0 {
                // A stale, context-free callback must never write into a later driver's buffers.
                DISPOSE_FAILED.store(true, Release);
            }
            if let Some((mode, hz)) = self.restore {
                if self.format(SET_FORMAT, mode).is_ok() && hz.is_finite() && hz > 0.0 {
                    (v.set_rate)(d, hz);
                }
            }
            (v.release)(d);
        }
    }
}

pub(super) struct Output {
    queue: Arc<Queue>,
    owner: Option<JoinHandle<()>>,
    filled: usize,
}

impl Output {
    pub(super) fn open(driver: &str, rate: u32, channels: u16) -> Result<Self> {
        if !cfg!(target_pointer_width = "64") || channels == 0 || rate == 0 || rate % 8 != 0 {
            return Err(Error::other("ASIO 原生 DSD 输出参数无效或平台不受支持"));
        }
        let (_, id) = registered().into_iter().find(|(name, _)| name == driver)
            .ok_or_else(|| Error::new(ErrorKind::NotFound, "未找到所选 ASIO 驱动，请刷新设备列表"))?;
        let (ready, receiver) = mpsc::sync_channel(0);
        // Keep a wedged in-process driver off the player worker, without forcibly killing COM.
        let owner = thread::Builder::new().name("music1-asio".into()).stack_size(4 << 20).spawn(move || {
            if CLAIMED.swap(true, Acquire) {
                let _ = ready.send(Err(Error::other("ASIO 驱动正在使用中")));
                return;
            }
            if DISPOSE_FAILED.load(Acquire) {
                CLAIMED.store(false, Release);
                let _ = ready.send(Err(Error::other("上次 ASIO 设备释放失败，请重启播放器")));
                return;
            }
            let result = unsafe { CoInitializeEx(None, COINIT_APARTMENTTHREADED) }.ok()
                .map_err(Error::other).and_then(|_| {
                    let result = Session::serve(id, rate, channels, &ready);
                    unsafe { CoUninitialize() };
                    result
                });
            CLAIMED.store(false, Release);
            if let Err(error) = result {
                let _ = ready.send(Err(error));
            }
        })?;
        let queue = receiver.recv_timeout(Duration::from_secs(8)).map_err(|err| match err {
            mpsc::RecvTimeoutError::Timeout => Error::new(ErrorKind::TimedOut, "ASIO 驱动初始化超时"),
            mpsc::RecvTimeoutError::Disconnected => Error::other("ASIO 驱动初始化中断"),
        })??;
        let output = Self { queue, owner: Some(owner), filled: 0 };
        output.queue.wait(|| output.queue.ticks.load(Acquire) >= 3)?;
        Ok(output)
    }

    fn publish(&mut self) {
        let q = &self.queue;
        let next = q.written.fetch_add(1, Release).wrapping_add(1);
        if next.wrapping_sub(q.read.load(Acquire)) >= q.slots.len() / 4 {
            q.primed.store(true, Release);
        }
        self.filled = 0;
    }

    pub(super) fn write(&mut self, planes: &[Vec<u8>], mut offset: usize, mut len: usize) -> Result<()> {
        if planes.len() != self.queue.channels || planes.iter().any(|p| offset > p.len() || len > p.len() - offset) {
            return Err(Error::new(ErrorKind::InvalidInput, "原生 DSD 声道数或数据长度不正确"));
        }
        while len != 0 {
            let q = &self.queue;
            let seq = q.written.load(Relaxed);
            q.wait(|| seq.wrapping_sub(q.read.load(Acquire)) < q.slots.len())?;
            let slot = unsafe { &mut *q.slots[seq % q.slots.len()].get() };
            let n = len.min(q.bytes - self.filled);
            for (dst, src) in slot.chunks_exact_mut(q.bytes).zip(planes) {
                dst[self.filled..self.filled + n].copy_from_slice(&src[offset..offset + n]);
            }
            self.filled += n;
            if self.filled == q.bytes {
                self.publish();
            }
            offset += n;
            len -= n;
        }
        Ok(())
    }

    pub(super) fn pending_bits(&self) -> u64 {
        let q = &self.queue;
        let blocks = q.written.load(Relaxed).wrapping_sub(q.read.load(Acquire));
        ((blocks * q.bytes + self.filled) * 8) as u64 + q.latency_bits
    }

    pub(super) fn drain(&mut self) -> Result<()> {
        if self.filled != 0 {
            let q = &self.queue;
            let slot = unsafe { &mut *q.slots[q.written.load(Relaxed) % q.slots.len()].get() };
            for dst in slot.chunks_exact_mut(q.bytes) {
                dst[self.filled..].fill(SILENCE);
            }
            self.publish();
        }
        self.queue.primed.store(true, Release);
        self.queue.finish()
    }

    pub(super) fn flush(&mut self) -> Result<()> {
        self.filled = 0;
        self.queue.primed.store(false, Release);
        self.queue.discard.store(true, Release);
        self.queue.finish()
    }
}

impl Drop for Output {
    fn drop(&mut self) {
        let _ = unsafe { SetEvent(HANDLE(self.queue.stop.as_raw_handle())) };
        if let Some(owner) = self.owner.take() {
            let _ = owner.join();
        }
    }
}
