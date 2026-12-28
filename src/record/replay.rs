use super::*;
use crate::app::Command;
use crate::toast::{self, Kind};
use windows::Win32::System::Com::{IStream, STREAM_SEEK_END, STREAM_SEEK_SET};
use windows::Win32::UI::Shell::SHCreateMemStream;

const SECONDS: usize = 30;
const SEGMENT_SECONDS: usize = 5;

thread_local! {
    static CAPTURE: RefCell<Option<Capture>> = const { RefCell::new(None) };
    static EXPORT: RefCell<Option<Export>> = const { RefCell::new(None) };
}

struct Job<T> {
    thread: JoinHandle<()>,
    result: Receiver<Result<T, String>>,
}

impl<T: Send + 'static> Job<T> {
    fn start(run: impl FnOnce() -> Result<T, String> + Send + 'static) -> Self {
        let hwnd = state::try_with(|s| s.controller.0 as isize).unwrap_or(0);
        let (tx, result) = mpsc::channel();
        let thread = std::thread::spawn(move || {
            let outcome = match std::panic::catch_unwind(std::panic::AssertUnwindSafe(run)) {
                Ok(result) => result,
                Err(_) => Err("replay worker panicked".into()),
            };
            let _ = tx.send(outcome);
            if hwnd != 0 {
                Command::ReplayChanged.post(HWND(hwnd as _));
            }
        });
        Self { thread, result }
    }

    fn try_recv(&self) -> Option<Result<T, String>> {
        match self.result.try_recv() {
            Ok(outcome) => Some(outcome),
            Err(mpsc::TryRecvError::Empty) => None,
            Err(mpsc::TryRecvError::Disconnected) => {
                Some(Err("replay worker exited unexpectedly".into()))
            }
        }
    }
}

struct Capture {
    config: AudioConfig,
    stop: Arc<AtomicBool>,
    requests: Sender<Sender<Clip>>,
    ready: Arc<AtomicBool>,
    job: Job<()>,
}

struct Export {
    cancel: Arc<AtomicBool>,
    job: Job<(PathBuf, RecInfo)>,
}

pub(super) struct Session {
    requests: Receiver<Sender<Clip>>,
    ready: Arc<AtomicBool>,
}

pub fn toggle() {
    set_enabled(state::with(|s| !s.settings.replay_enabled));
}

pub fn set_enabled(enabled: bool) {
    let hwnd = state::with(|s| {
        s.settings.replay_enabled = enabled;
        storage::save_settings(&s.settings);
        s.controller
    });
    Command::ReloadHotkeys.post(hwnd);
    refresh_replay_switch();
    panel::refresh();
}

pub fn sync() {
    let (enabled, config) = state::with(|s| {
        (
            s.settings.replay_enabled,
            AudioConfig::from(&s.settings),
        )
    });
    CAPTURE.with(|slot| {
        if enabled
            && slot
                .borrow()
                .as_ref()
                .is_some_and(|c| c.config == config)
        {
            return;
        }
        if let Some(old) = slot.take() {
            old.stop.store(true, Ordering::Relaxed);
            let _ = old.job.thread.join();
        }
        if !enabled {
            return;
        }
        let stop = Arc::new(AtomicBool::new(false));
        let worker_stop = stop.clone();
        let cfg = config.clone();
        let (requests, rx) = mpsc::channel();
        let ready = Arc::new(AtomicBool::new(false));
        let session = Session {
            requests: rx,
            ready: ready.clone(),
        };
        let monitor = monitor::primary();
        let preopened_wgc = SendWgc(
            monitor
                .as_ref()
                .and_then(|m| capture::open_preopened_wgc(m.hmon, true)),
        );
        let hmon = monitor.map(|m| m.hmon.0 as isize);
        let job = Job::start(move || {
            let preopened_wgc = preopened_wgc;
            let hmon = hmon.ok_or("No primary monitor")?;
            with_media(|| {
                run_recording(
                    Target::Replay(&session),
                    hmon,
                    &cfg,
                    &worker_stop,
                    preopened_wgc.0,
                )
                .map(|_| ())
            })
        });
        slot.replace(Some(Capture {
            config,
            stop,
            requests,
            ready,
            job,
        }));
    });
}

pub fn save() {
    if EXPORT.with(|slot| slot.borrow().is_some()) {
        toast::show(Kind::Info, &i18n::t("toast.replay_busy"), None);
        return;
    }
    let (tx, rx) = mpsc::channel();
    let sent = CAPTURE.with(|slot| {
        slot.borrow()
            .as_ref()
            .is_some_and(|c| c.ready.load(Ordering::Relaxed) && c.requests.send(tx).is_ok())
    });
    if !sent {
        toast::show(Kind::Error, &i18n::t("toast.replay_wait"), None);
        return;
    }
    let path = state::with(|s| {
        s.settings.recordings_dir().join(
            s.settings
                .recording_name(storage::chrono_like::Stamp::now()),
        )
    });
    let cancel = Arc::new(AtomicBool::new(false));
    let worker_cancel = cancel.clone();
    let job = Job::start(move || {
        let clip = rx.recv().map_err(|_| "Replay capture stopped")?;
        if worker_cancel.load(Ordering::Relaxed) {
            return Err("Replay export cancelled".into());
        }
        let path = reserve_recording(path).map_err(|e| e.to_string())?;
        match with_media(|| clip.export(&path, &worker_cancel)) {
            Ok(info) => Ok((path, info)),
            Err(error) => {
                let _ = std::fs::remove_file(path);
                Err(error)
            }
        }
    });
    EXPORT.with(|slot| slot.replace(Some(Export { cancel, job })));
    toast::show(Kind::Info, &i18n::t("toast.replay_busy"), None);
}

pub fn poll(silent: bool) {
    let failed = CAPTURE.with(|slot| {
        let outcome = slot.borrow().as_ref()?.job.try_recv()?;
        if let Some(old) = slot.take() {
            let _ = old.job.thread.join();
        }
        outcome.err()
    });
    if let Some(error) = failed {
        crate::controller::trace(&format!("record: replay stopped: {error}"));
        set_enabled(false);
        if !silent {
            toast::show(Kind::Error, &i18n::t("toast.replay_failed"), None);
        }
    }
    let done = EXPORT.with(|slot| {
        let outcome = slot.borrow().as_ref()?.job.try_recv()?;
        if let Some(export) = slot.take() {
            let _ = export.job.thread.join();
        }
        Some(outcome)
    });
    match done {
        Some(Ok((path, info))) => {
            finish_file(path, Ok(info), silent);
            panel::refresh();
        }
        Some(Err(error)) => {
            crate::controller::trace(&format!("record: replay export: {error}"));
            if !silent {
                toast::show(Kind::Error, &i18n::t("toast.replay_save_failed"), None);
            }
        }
        None => {}
    }
}

pub fn shutdown() {
    if let Some(old) = CAPTURE.with(|slot| slot.take()) {
        old.stop.store(true, Ordering::Relaxed);
    }
    poll(true);
    if let Some(export) = EXPORT.with(|slot| slot.take()) {
        export.cancel.store(true, Ordering::Relaxed);
    }
}

pub(super) fn advance(index: &mut i64, elapsed: Duration, fps: u32) -> usize {
    let elapsed_ticks = (elapsed.as_nanos() * fps as u128 / 1_000_000_000) as i64;
    let missed = (elapsed_ticks - *index).max(0);
    *index += missed;
    (missed as usize + 1).min(SECONDS * fps as usize)
}

struct Segment {
    video: Vec<u8>,
    ticks: Vec<usize>,
}

#[derive(Clone)]
struct Clip {
    width: u32,
    height: u32,
    fps: u32,
    quality: storage::VideoQuality,
    hardware: bool,
    segments: VecDeque<Arc<Segment>>,
    audio: Vec<i16>,
}

impl Clip {
    fn end(&self) -> usize {
        self.segments
            .back()
            .and_then(|s| s.ticks.last())
            .map_or(0, |t| t + 1)
    }

    fn start(&self) -> usize {
        self.end().saturating_sub(self.fps as usize * SECONDS)
    }

    fn push(&mut self, segment: Segment) {
        self.segments.push_back(Arc::new(segment));
        let limit = SECONDS * SAMPLE_RATE as usize * CHANNELS;
        self.audio.drain(..self.audio.len().saturating_sub(limit));
        let start = self.start();
        while self
            .segments
            .front()
            .is_some_and(|s| s.ticks.last().is_none_or(|&t| t < start))
        {
            self.segments.pop_front();
        }
    }
}

pub(super) struct Buffer<'a> {
    session: &'a Session,
    attributes: IMFAttributes,
    memory: IStream,
    clip: Clip,
    ticks: Vec<usize>,
}

fn memory_stream(data: Option<&[u8]>) -> Result<IStream, String> {
    unsafe { SHCreateMemStream(data) }.ok_or_else(|| "Could not allocate replay stream".into())
}

fn memory_attributes(attrs: Option<&IMFAttributes>) -> Result<IMFAttributes, String> {
    let attributes = match attrs {
        Some(attrs) => attrs.clone(),
        None => {
            let mut attrs = None;
            unsafe { MFCreateAttributes(&mut attrs, 1) }.map_err(|e| e.to_string())?;
            attrs.ok_or("Missing replay attributes")?
        }
    };
    unsafe { attributes.SetGUID(&MF_TRANSCODE_CONTAINERTYPE, &MFTranscodeContainerType_MPEG4) }
        .map_err(|e| e.to_string())?;
    Ok(attributes)
}

fn memory_writer(memory: &IStream, attributes: &IMFAttributes) -> Result<IMFSinkWriter, String> {
    unsafe {
        let bytes = MFCreateMFByteStreamOnStream(memory).map_err(|e| e.to_string())?;
        MFCreateSinkWriterFromURL(PCWSTR::null(), &bytes, attributes)
            .map_err(|e| format!("replay writer: {e:?}"))
    }
}

fn memory_bytes(memory: &IStream) -> Result<Vec<u8>, String> {
    unsafe {
        let mut len = 0;
        memory
            .Seek(0, STREAM_SEEK_END, Some(&mut len))
            .map_err(|e| e.to_string())?;
        memory
            .Seek(0, STREAM_SEEK_SET, None)
            .map_err(|e| e.to_string())?;
        let len = u32::try_from(len).map_err(|_| "Oversized replay segment")?;
        let mut video = vec![0; len as usize];
        let mut read = 0;
        memory
            .Read(video.as_mut_ptr().cast(), len, Some(&mut read))
            .ok()
            .map_err(|e| e.to_string())?;
        if read != len || len == 0 {
            return Err("Incomplete replay segment".into());
        }
        Ok(video)
    }
}

impl<'a> Buffer<'a> {
    pub(super) fn new(
        session: &'a Session,
        attrs: Option<&IMFAttributes>,
        width: u32,
        height: u32,
        fps: u32,
        quality: storage::VideoQuality,
    ) -> Result<Self, String> {
        let attributes = memory_attributes(attrs)?;
        Ok(Self {
            session,
            attributes,
            memory: memory_stream(None)?,
            clip: Clip {
                width,
                height,
                fps,
                quality,
                hardware: attrs.is_some(),
                segments: VecDeque::new(),
                audio: Vec::new(),
            },
            ticks: Vec::new(),
        })
    }

    pub(super) fn writer(&self) -> Result<IMFSinkWriter, String> {
        memory_writer(&self.memory, &self.attributes)
    }

    fn seal(&mut self, writer: &IMFSinkWriter) -> Result<(), String> {
        unsafe { writer.Finalize() }.map_err(|e| format!("replay finalize: {e:?}"))?;
        let video = memory_bytes(&self.memory)?;
        self.clip.push(Segment {
            video,
            ticks: std::mem::take(&mut self.ticks),
        });
        Ok(())
    }

    pub(super) fn write_audio(&mut self, pcm: &[i16]) {
        self.clip.audio.extend_from_slice(pcm);
    }

    pub(super) fn finish(&mut self, writer: &IMFSinkWriter) -> Result<(), String> {
        let mut sealed = false;
        while let Ok(tx) = self.session.requests.try_recv() {
            if !sealed && !self.ticks.is_empty() {
                self.seal(writer)?;
                sealed = true;
            }
            if !self.clip.segments.is_empty() {
                let _ = tx.send(self.clip.clone());
            }
        }
        Ok(())
    }

    pub(super) fn next_frame(
        &mut self,
        writer: &mut IMFSinkWriter,
        index: &mut u32,
        timestamp: i64,
    ) -> Result<i64, String> {
        let fps = self.clip.fps;
        let tick = ((timestamp * fps as i64 + 5_000_000) / 10_000_000) as usize;
        if let Some(&first) = self.ticks.first() {
            let request = self.session.requests.try_recv().ok();
            if request.is_some() || tick - first >= SEGMENT_SECONDS * fps as usize {
                self.seal(writer)?;
                if let Some(tx) = request {
                    let _ = tx.send(self.clip.clone());
                }
                self.memory = memory_stream(None)?;
                *writer = self.writer()?;
                *index = unsafe {
                    setup_sink_streams(
                        writer,
                        self.clip.width,
                        self.clip.height,
                        false,
                        fps,
                        self.clip.quality,
                        &MFVideoFormat_RGB32,
                    )?
                }
                .0;
            }
        }
        let time = self.ticks.len() as i64 * 10_000_000 / fps as i64;
        self.ticks.push(tick);
        if self.ticks.len() == 1 {
            self.session.ready.store(true, Ordering::Relaxed);
        }
        Ok(time)
    }
}

struct Nv12Layout {
    stride: u32,
    rows: u32,
}

impl Nv12Layout {
    fn read(reader: &IMFSourceReader, stream: u32) -> Result<Self, String> {
        unsafe {
            let media = reader
                .GetCurrentMediaType(stream)
                .map_err(|e| e.to_string())?;
            let size = media
                .GetUINT64(&MF_MT_FRAME_SIZE)
                .map_err(|e| e.to_string())?;
            let stride = media
                .GetUINT32(&MF_MT_DEFAULT_STRIDE)
                .unwrap_or((size >> 32) as u32);
            Ok(Self {
                stride,
                rows: size as u32,
            })
        }
    }

    fn visible_sample(
        &self,
        sample: IMFSample,
        width: u32,
        height: u32,
    ) -> Result<IMFSample, String> {
        if self.stride == width && self.rows == height {
            return Ok(sample);
        }
        if self.stride < width || self.rows < height || self.stride > i32::MAX as u32 {
            return Err("Invalid replay decoder dimensions".into());
        }
        let src_uv = u64::from(self.stride) * u64::from(self.rows);
        let required = src_uv + u64::from(self.stride) * u64::from(height / 2);
        let dst_uv = u64::from(width) * u64::from(height);
        let len = u32::try_from(dst_uv + dst_uv / 2).map_err(|_| "Replay frame too large")?;
        let (packed, dst) = memory_sample(len)?;
        unsafe {
            let src = sample
                .ConvertToContiguousBuffer()
                .map_err(|e| e.to_string())?;
            let mut input = std::ptr::null_mut();
            let mut output = std::ptr::null_mut();
            let mut available = 0;
            src.Lock(&mut input, None, Some(&mut available))
                .map_err(|e| e.to_string())?;
            if u64::from(available) < required {
                let _ = src.Unlock();
                return Err(format!(
                    "Short NV12 frame: {available} bytes, need {required}"
                ));
            }
            if let Err(e) = dst.Lock(&mut output, None, None) {
                let _ = src.Unlock();
                return Err(e.to_string());
            }
            let copy = MFCopyImage(
                output,
                width as i32,
                input,
                self.stride as i32,
                width,
                height,
            )
            .and_then(|_| {
                MFCopyImage(
                    output.add(dst_uv as usize),
                    width as i32,
                    input.add(src_uv as usize),
                    self.stride as i32,
                    width,
                    height / 2,
                )
            });
            copy.and(dst.Unlock())
                .and(src.Unlock())
                .map_err(|e| e.to_string())?;
            dst.SetCurrentLength(len).map_err(|e| e.to_string())?;
        }
        Ok(packed)
    }
}

impl Segment {
    fn reader(&self) -> Result<IMFSourceReader, String> {
        let memory = memory_stream(Some(&self.video))?;
        unsafe {
            let bytes = MFCreateMFByteStreamOnStream(&memory).map_err(|e| e.to_string())?;
            MFCreateSourceReaderFromByteStream(&bytes, None::<&IMFAttributes>)
                .map_err(|e| format!("replay reader: {e:?}"))
        }
    }
}

fn sequence_header(media: &IMFMediaType) -> windows::core::Result<Vec<u8>> {
    unsafe {
        let mut bytes = vec![0; media.GetBlobSize(&MF_MT_MPEG_SEQUENCE_HEADER)? as usize];
        media.GetBlob(&MF_MT_MPEG_SEQUENCE_HEADER, &mut bytes, None)?;
        Ok(bytes)
    }
}

impl Clip {
    fn export(&self, path: &std::path::Path, cancel: &AtomicBool) -> Result<RecInfo, String> {
        match self.write(path, true, None, cancel) {
            Ok(info) => return Ok(info),
            Err(error) if cancel.load(Ordering::Relaxed) => return Err(error),
            Err(error) => {
                crate::controller::trace(&format!("record: replay requires re-encoding: {error}"));
            }
        }
        let attrs = unsafe { sink_attributes(None) }?;
        self.write(path, false, Some(&attrs), cancel).or_else(|error| {
            if cancel.load(Ordering::Relaxed) {
                return Err(error);
            }
            crate::controller::trace(&format!(
                "record: replay export retrying in software: {error}"
            ));
            self.write(path, false, None, cancel)
        })
    }

    fn write(
        &self,
        path: &std::path::Path,
        passthrough: bool,
        attrs: Option<&IMFAttributes>,
        cancel: &AtomicBool,
    ) -> Result<RecInfo, String> {
        if cancel.load(Ordering::Relaxed) {
            return Err("Replay export cancelled".into());
        }
        // Truncate before every attempt so a partial passthrough/hardware write
        // never leaves trailing bytes when retrying on the same reserved path.
        std::fs::File::create(path).map_err(|e| e.to_string())?;
        let length = self.end() - self.start();
        let wide = HSTRING::from(path.as_os_str());
        let writer = unsafe { MFCreateSinkWriterFromURL(&wide, None::<&IMFByteStream>, attrs) }
            .map_err(|e| e.to_string())?;
        let result = self.write_to(&writer, passthrough, self.start(), cancel);
        drop(writer);
        result?;
        Ok(RecInfo {
            width: self.width,
            height: self.height,
            duration_secs: (length as u32 / self.fps).max(1),
            size_bytes: std::fs::metadata(path).map_err(|e| e.to_string())?.len(),
        })
    }

    fn trim_head(
        &self,
        first: &Arc<Segment>,
        start: usize,
        cancel: &AtomicBool,
    ) -> Result<Segment, String> {
        let memory = memory_stream(None)?;
        let attrs = if self.hardware {
            Some(unsafe { sink_attributes(None) }?)
        } else {
            None
        };
        let attrs = memory_attributes(attrs.as_ref())?;
        let head = Clip {
            width: self.width,
            height: self.height,
            fps: self.fps,
            quality: self.quality,
            hardware: self.hardware,
            segments: VecDeque::from([first.clone()]),
            audio: Vec::new(),
        };
        head.write_to(&memory_writer(&memory, &attrs)?, false, start, cancel)?;
        Ok(Segment {
            video: memory_bytes(&memory)?,
            ticks: first.ticks[first.ticks.partition_point(|&tick| tick < start)..].to_vec(),
        })
    }

    fn write_to(
        &self,
        writer: &IMFSinkWriter,
        passthrough: bool,
        start: usize,
        cancel: &AtomicBool,
    ) -> Result<(), String> {
        let with_audio = !self.audio.is_empty();
        let samples = (SAMPLE_RATE / self.fps) as usize * CHANNELS;
        let time = |n: usize| n as i64 * 10_000_000 / self.fps as i64;
        let length = self.end() - start;
        if with_audio && self.audio.len() != length * samples {
            return Err("Incomplete replay audio".into());
        }
        let mut position = 0;
        unsafe {
            let stream = MF_SOURCE_READER_FIRST_VIDEO_STREAM.0 as u32;
            let mut header = None;
            let mut video = 0;
            let mut audio = None;
            for (part, segment) in self.segments.iter().enumerate() {
                if cancel.load(Ordering::Relaxed) {
                    return Err("Replay export cancelled".into());
                }
                let trimmed;
                let segment = if passthrough && part == 0 && segment.ticks[0] < start {
                    trimmed = self.trim_head(segment, start, cancel)?;
                    &trimmed
                } else {
                    segment.as_ref()
                };
                let reader = segment.reader()?;
                let mut layout = if passthrough {
                    let media = reader
                        .GetCurrentMediaType(stream)
                        .map_err(|e| e.to_string())?;
                    let bytes = sequence_header(&media).map_err(|e| e.to_string())?;
                    if let Some(previous) = &header {
                        if previous != &bytes {
                            return Err("Different H.264 headers".into());
                        }
                    } else {
                        video = writer.AddStream(&media).map_err(|e| e.to_string())?;
                        audio = setup_audio(writer, with_audio)?;
                        writer
                            .SetInputMediaType(video, &media, None::<&IMFAttributes>)
                            .map_err(|e| e.to_string())?;
                        writer.BeginWriting().map_err(|e| e.to_string())?;
                        header = Some(bytes);
                    }
                    None
                } else {
                    if part == 0 {
                        (video, audio) = setup_sink_streams(
                            writer,
                            self.width,
                            self.height,
                            with_audio,
                            self.fps,
                            self.quality,
                            &MFVideoFormat_NV12,
                        )?;
                    }
                    let format = MFCreateMediaType().map_err(|e| e.to_string())?;
                    format
                        .SetGUID(&MF_MT_MAJOR_TYPE, &MFMediaType_Video)
                        .map_err(|e| e.to_string())?;
                    format
                        .SetGUID(&MF_MT_SUBTYPE, &MFVideoFormat_NV12)
                        .map_err(|e| e.to_string())?;
                    reader
                        .SetCurrentMediaType(stream, None, &format)
                        .map_err(|e| format!("replay decoder: {e:?}"))?;
                    Some(Nv12Layout::read(&reader, stream)?)
                };
                let mut i = 0;
                let mut last_time = None;
                while i < segment.ticks.len() {
                    if cancel.load(Ordering::Relaxed) {
                        return Err("Replay export cancelled".into());
                    }
                    let mut flags = 0;
                    let mut sample = None;
                    reader
                        .ReadSample(stream, 0, None, Some(&mut flags), None, Some(&mut sample))
                        .map_err(|e| format!("replay read: {e:?}"))?;
                    if flags & MF_SOURCE_READERF_CURRENTMEDIATYPECHANGED.0 as u32 != 0 {
                        if passthrough {
                            return Err("Replay format changed".into());
                        }
                        layout = Some(Nv12Layout::read(&reader, stream)?);
                    }
                    let Some(sample) = sample else {
                        if flags
                            & (MF_SOURCE_READERF_ENDOFSTREAM.0 | MF_SOURCE_READERF_ERROR.0) as u32
                            != 0
                        {
                            return Err(format!(
                                "Short replay segment: {i}/{}",
                                segment.ticks.len()
                            ));
                        }
                        continue;
                    };
                    let tick = segment.ticks[i];
                    i += 1;
                    if passthrough {
                        let ts = sample.GetSampleTime().map_err(|e| e.to_string())?;
                        if last_time.is_some_and(|prev| ts <= prev) {
                            return Err("Reordered H.264 frames".into());
                        }
                        last_time = Some(ts);
                    }
                    if tick < start {
                        continue;
                    }
                    let sample = if let Some(layout) = &layout {
                        layout.visible_sample(sample, self.width, self.height)?
                    } else {
                        if (position == 0 || i == 1)
                            && sample.GetUINT32(&MFSampleExtension_CleanPoint).unwrap_or(0) == 0
                        {
                            return Err("Trim requires decoding".into());
                        }
                        let _ = sample.DeleteItem(&MFSampleExtension_DecodeTimestamp);
                        sample
                    };
                    let next = segment
                        .ticks
                        .get(i)
                        .or_else(|| self.segments.get(part + 1)?.ticks.first())
                        .map_or(length, |&t| t - start);
                    sample
                        .SetSampleTime(time(position))
                        .map_err(|e| e.to_string())?;
                    sample
                        .SetSampleDuration(time(next) - time(position))
                        .map_err(|e| e.to_string())?;
                    writer
                        .WriteSample(video, &sample)
                        .map_err(|e| format!("replay write: {e:?}"))?;
                    if with_audio {
                        for chunk in
                            self.audio[position * samples..next * samples].chunks_exact(samples)
                        {
                            write_audio_to(writer, &mut audio, chunk)?;
                        }
                    }
                    position = next;
                }
            }
            writer
                .Finalize()
                .map_err(|e| format!("replay finalize: {e:?}"))?;
        }
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn replay_colors_stay_aligned_at_padded_resolutions() {
        with_media(|| {
            for (width, height) in [(1920, 1080), (1366, 768)] {
                let colors = [
                    [230u8, 30, 30],
                    [20, 200, 30],
                    [10, 30, 240],
                    [255, 200, 0],
                    [0, 210, 210],
                    [225, 20, 190],
                    [20, 20, 20],
                    [230, 230, 230],
                ];
                let color_at =
                    |x: u32, y: u32| colors[((y * 2 / height) * 4 + x * 4 / width) as usize];
                let mut frame = Vec::with_capacity((width * height * 4) as usize);
                for y in 0..height {
                    for x in 0..width {
                        let [r, g, b] = color_at(x, y);
                        frame.extend_from_slice(&[b, g, r, 255]);
                    }
                }
                let (tx, requests) = mpsc::channel();
                let session = Session {
                    requests,
                    ready: Arc::default(),
                };
                let mut sink = MediaSink::new(
                    Target::Replay(&session),
                    None,
                    width,
                    height,
                    false,
                    60,
                    storage::VideoQuality::Medium,
                )?;
                let (reply, rx) = mpsc::channel();
                for i in 0..=12 {
                    if i == 12 {
                        tx.send(reply.clone()).unwrap();
                    }
                    sink.write_frame(&frame, i * 10_000_000 / 60, 166667)?;
                }
                let clip = rx.try_recv().unwrap();
                let export = TestFile::new("color-final");
                clip.write(&export.0, false, None, &AtomicBool::new(false))?;
                let (w, h, rgba) =
                    crate::panel::render::video_thumbnail_pixels(export.0.to_str().unwrap())
                        .unwrap();
                assert!(w >= width && h >= height);
                for y in [0, height / 2 - 10, height / 2 + 10, height - 2] {
                    for x in [32, width * 3 / 8, width * 5 / 8, width - 32] {
                        let i = ((y * w + x) * 4) as usize;
                        let actual = &rgba[i..i + 3];
                        let expected = color_at(x, y);
                        assert!(
                            actual
                                .iter()
                                .zip(expected)
                                .all(|(&a, b)| a.abs_diff(b) < 24),
                            "{width}x{height} ({x},{y}): {actual:?}, expected {expected:?}"
                        );
                    }
                }
            }
            Ok(())
        })
        .unwrap();
    }

    #[test]
    fn rolling_snapshot_keeps_only_one_partial_leading_segment() {
        for fps in [30, 60] {
            let mut clip = Clip {
                width: 320,
                height: 240,
                fps,
                quality: storage::VideoQuality::Medium,
                hardware: false,
                segments: VecDeque::new(),
                audio: Vec::new(),
            };
            let mut total = 0;
            for count in [1, 77, 52, 149, 6, 145].into_iter().cycle().take(100) {
                clip.push(Segment {
                    video: vec![],
                    ticks: (total..total + count).collect(),
                });
                total += count;
                assert_eq!(clip.end() - clip.start(), total.min(fps as usize * 30));
                assert!(clip.start() <= *clip.segments[0].ticks.last().unwrap());
            }
        }
    }

    #[test]
    fn save_before_stop_keeps_thirty_seconds_when_capture_falls_behind() {
        with_media(|| {
            let (tx, requests) = mpsc::channel();
            let session = Session {
                requests,
                ready: Arc::default(),
            };
            let mut sink = MediaSink::new(
                Target::Replay(&session),
                None,
                320,
                240,
                true,
                60,
                storage::VideoQuality::Medium,
            )?;
            let mut frame = vec![0; 320 * 240 * 4];
            let mut index = 0;
            for tick in (0..1860u64).step_by(2).chain([1859]) {
                let elapsed = Duration::from_nanos((tick * 1_000_000_000).div_ceil(60));
                let audio_ticks = advance(&mut index, elapsed, 60);
                assert_eq!(index as u64, tick);
                if tick == 60 {
                    frame.fill(110);
                }
                if tick == 1859 {
                    frame.fill(240);
                }
                sink.write_frame(&frame, index * 10_000_000 / 60, 166667)?;
                sink.write_audio(&vec![0; audio_ticks * 1600])?;
                index += 1;
            }
            let (reply, rx) = mpsc::channel();
            tx.send(reply).unwrap();
            sink.finalize()?;
            let clip = rx.try_recv().unwrap();
            assert_eq!((clip.start(), clip.end()), (60, 1860));
            assert_eq!(clip.audio.len(), 30 * SAMPLE_RATE as usize * CHANNELS);
            let file = TestFile::new("slow");
            assert_eq!(
                clip.export(&file.0, &AtomicBool::new(false))?.duration_secs,
                30
            );
            verify_times(&file.0, 901, true, |n| (n * 2).min(1799) * 10_000_000 / 60).unwrap();
            Ok(())
        })
        .unwrap();
    }

    #[test]
    fn exports_synthetic_video_across_segments() {
        with_media(|| {
            let (tx, requests) = mpsc::channel();
            let session = Session {
                requests,
                ready: Arc::default(),
            };
            let mut sink = MediaSink::new(
                Target::Replay(&session),
                None,
                320,
                240,
                true,
                30,
                storage::VideoQuality::Medium,
            )?;
            let mut frame = vec![0u8; 320 * 240 * 4];
            let audio = vec![0i16; 3200];
            let (reply, rx) = mpsc::channel();
            for i in 0..=925 {
                if i == 25 {
                    frame.fill(110);
                }
                if i == 924 {
                    frame.fill(240);
                }
                if i == 925 {
                    tx.send(reply.clone()).unwrap();
                    frame.fill(0);
                }
                sink.write_frame(&frame, i * 10_000_000 / 30, 333333)?;
                sink.write_audio(&audio)?;
            }
            let clip = rx.try_recv().unwrap();
            assert_eq!(clip.start(), 25);
            let file = TestFile::new("long");
            let info = clip.write(&file.0, true, None, &AtomicBool::new(false))?;
            verify_mp4(&file.0, 900, 30, true).unwrap();
            assert!(info.size_bytes > 1000);
            assert_eq!(info.duration_secs, 30);
            Ok(())
        })
        .unwrap();
    }

    struct TestFile(PathBuf);

    impl TestFile {
        fn new(label: &str) -> Self {
            let path =
                std::env::temp_dir().join(format!("clipo-test-{}-{label}.mp4", std::process::id()));
            std::fs::File::create_new(&path).unwrap();
            Self(path)
        }
    }

    impl Drop for TestFile {
        fn drop(&mut self) {
            let _ = std::fs::remove_file(&self.0);
        }
    }

    #[test]
    fn recording_and_replay_cannot_overwrite_each_other() {
        let first = TestFile::new("same-second");
        let second = TestFile(reserve_recording(first.0.clone()).unwrap());
        assert_ne!(first.0, second.0);
        assert!(first.0.exists() && second.0.exists());
    }

    #[test]
    fn normal_recording_still_writes_video_and_audio() {
        with_media(|| {
            let file = TestFile::new("normal");
            let mut sink = MediaSink::new(
                Target::File(&file.0),
                None,
                320,
                240,
                true,
                30,
                storage::VideoQuality::Medium,
            )?;
            for i in 0..30 {
                let color = if i == 29 { 240 } else { 110 };
                sink.write_frame(&vec![color; 320 * 240 * 4], i * 10_000_000 / 30, 333333)?;
                sink.write_audio(&[0; 3200])?;
            }
            sink.finalize()?;
            drop(sink);
            verify_mp4(&file.0, 30, 30, true).unwrap();
            Ok(())
        })
        .unwrap();
    }

    #[test]
    fn early_saves_keep_the_previous_frames_without_audio() {
        with_media(|| {
            let (tx, requests) = mpsc::channel();
            let session = Session {
                requests,
                ready: Arc::default(),
            };
            let mut sink = MediaSink::new(
                Target::Replay(&session),
                None,
                320,
                240,
                false,
                60,
                storage::VideoQuality::Medium,
            )?;
            let (reply, rx) = mpsc::channel();
            for i in 0..=60 {
                if i == 15 || i == 60 {
                    tx.send(reply.clone()).unwrap();
                }
                let color = if i == 14 || i == 59 { 240 } else { 110 };
                sink.write_frame(&vec![color; 320 * 240 * 4], i * 10_000_000 / 60, 166667)?;
            }
            for n in [15, 60] {
                let clip = rx.try_recv().unwrap();
                assert_eq!(clip.end(), n);
                let file = TestFile::new(&format!("early-{n}"));
                clip.export(&file.0, &AtomicBool::new(false))?;
                verify_mp4(&file.0, n, 60, false).unwrap();
            }
            Ok(())
        })
        .unwrap();
    }

    fn verify_mp4(
        path: &std::path::Path,
        frames: usize,
        fps: i64,
        with_audio: bool,
    ) -> windows::core::Result<()> {
        verify_times(path, frames, with_audio, |n| n * 10_000_000 / fps)
    }

    fn verify_times(
        path: &std::path::Path,
        frames: usize,
        with_audio: bool,
        expected: impl Fn(i64) -> i64,
    ) -> windows::core::Result<()> {
        unsafe {
            let reader = MFCreateSourceReaderFromURL(
                &HSTRING::from(path.as_os_str()),
                None::<&IMFAttributes>,
            )?;
            let stream = MF_SOURCE_READER_FIRST_VIDEO_STREAM.0 as u32;
            let audio = MF_SOURCE_READER_FIRST_AUDIO_STREAM.0 as u32;
            if with_audio {
                assert_eq!(
                    reader
                        .GetNativeMediaType(audio, 0)?
                        .GetGUID(&MF_MT_SUBTYPE)?,
                    MFAudioFormat_AAC
                );
                reader.SetStreamSelection(audio, false)?;
            } else {
                assert!(reader.GetNativeMediaType(audio, 0).is_err());
            }
            let format = MFCreateMediaType()?;
            format.SetGUID(&MF_MT_MAJOR_TYPE, &MFMediaType_Video)?;
            format.SetGUID(&MF_MT_SUBTYPE, &MFVideoFormat_NV12)?;
            reader.SetCurrentMediaType(stream, None, &format)?;
            let mut count = 0;
            loop {
                let mut flags = 0;
                let mut sample = None;
                reader.ReadSample(stream, 0, None, Some(&mut flags), None, Some(&mut sample))?;
                if let Some(sample) = sample {
                    let timestamp = sample.GetSampleTime()?;
                    assert!(
                        (timestamp - expected(count as i64)).abs() < 2000,
                        "frame {count}: {timestamp}"
                    );
                    if count == 0 || count + 1 == frames {
                        let data = sample.ConvertToContiguousBuffer()?;
                        let mut ptr = std::ptr::null_mut();
                        data.Lock(&mut ptr, None, None)?;
                        let luma = *ptr;
                        data.Unlock()?;
                        if count == 0 {
                            assert!((90..140).contains(&luma), "first luma {luma}");
                        } else {
                            assert!(luma > 190, "last luma {luma}");
                        }
                    }
                    count += 1;
                }
                if flags & MF_SOURCE_READERF_ENDOFSTREAM.0 as u32 != 0 {
                    break;
                }
            }
            assert_eq!(count, frames);
            Ok(())
        }
    }

    #[test]
    fn audio_set_preserves_normal_and_replay_catchup_audio() {
        let frames_per_sec = SAMPLE_RATE as usize;
        let samples_per_sec = frames_per_sec * CHANNELS;

        // Normal recording (no backlog cap) keeps >1s of queued audio across stalls.
        let (tx, rx) = mpsc::channel();
        let mut normal = AudioSet::from_channels(None, Some(rx), None);
        tx.send(vec![1000i16; samples_per_sec]).unwrap();
        tx.send(vec![2000i16; samples_per_sec]).unwrap();
        tx.send(vec![3000i16; samples_per_sec]).unwrap();
        let out = normal.mix_frames(frames_per_sec * 3);
        assert_eq!(out[0], 1000);
        assert_eq!(out[samples_per_sec], 2000);
        assert_eq!(out[samples_per_sec * 2], 3000);

        // Replay catch-up via advance() preserves multi-second audio (no silence past 1s)
        // and only drops samples older than the catch-up window on extreme stalls.
        let (tx, rx) = mpsc::channel();
        let mut replay_audio =
            AudioSet::from_channels(None, Some(rx), Some(samples_per_sec));
        let mut index = 0i64;
        for sec in 1..=5i16 {
            tx.send(vec![sec * 100; samples_per_sec]).unwrap();
        }
        let ticks = advance(&mut index, Duration::from_secs(5), 30);
        assert_eq!(ticks, 5 * 30 + 1);
        let frames = ticks * (SAMPLE_RATE / 30) as usize;
        let out = replay_audio.mix_frames(frames);
        // All 5 seconds of real audio are preserved rather than replaced with silence.
        assert_eq!(out[0], 100);
        assert_eq!(out[samples_per_sec * 4], 500);

        // Stalling past the 30s replay window trims the oldest overflow and keeps the newest 30s.
        let (tx, rx) = mpsc::channel();
        let mut long_stall =
            AudioSet::from_channels(None, Some(rx), Some(samples_per_sec));
        for sec in 1..=35i16 {
            tx.send(vec![sec * 10; samples_per_sec]).unwrap();
        }
        let mut index = 0i64;
        let ticks = advance(&mut index, Duration::from_secs(35), 30);
        assert_eq!(ticks, SECONDS * 30);
        let out = long_stall.mix_frames(ticks * (SAMPLE_RATE / 30) as usize);
        // Seconds 1..=5 trimmed, seconds 6..=35 preserved.
        assert_eq!(out[0], 60);
        assert_eq!(out[samples_per_sec * 29], 350);
    }

    #[test]
    fn panicked_and_disconnected_jobs_report_failure() {
        let job: Job<()> = Job::start(|| panic!("boom"));
        let outcome = job.result.recv().expect("panic caught and sent");
        assert!(outcome.is_err());
        let _ = job.thread.join();

        let (tx, rx) = mpsc::channel::<Result<(), String>>();
        drop(tx);
        let disconnected = Job {
            thread: std::thread::spawn(|| {}),
            result: rx,
        };
        let outcome = disconnected.try_recv().expect("disconnected is immediate failure");
        assert!(outcome.is_err());
        let _ = disconnected.thread.join();
    }

    #[test]
    fn shutdown_does_not_block_on_running_export() {
        let (tx, rx) = mpsc::channel::<()>();
        let cancel = Arc::new(AtomicBool::new(false));
        let worker_cancel = cancel.clone();
        let job = Job::start(move || {
            let _ = rx.recv_timeout(Duration::from_secs(5));
            if worker_cancel.load(Ordering::Relaxed) {
                return Err("cancelled".into());
            }
            Err("unexpected".into())
        });
        EXPORT.with(|slot| {
            slot.replace(Some(Export {
                cancel: cancel.clone(),
                job,
            }));
        });
        let started = Instant::now();
        shutdown();
        assert!(started.elapsed() < Duration::from_millis(200));
        assert!(cancel.load(Ordering::Relaxed));
        assert!(EXPORT.with(|slot| slot.borrow().is_none()));
        drop(tx);
    }

    #[test]
    fn export_retry_truncates_partial_file() {
        with_media(|| {
            let (tx, requests) = mpsc::channel();
            let session = Session {
                requests,
                ready: Arc::default(),
            };
            let mut sink = MediaSink::new(
                Target::Replay(&session),
                None,
                320,
                240,
                false,
                60,
                storage::VideoQuality::Medium,
            )?;
            let (reply, rx) = mpsc::channel();
            for i in 0..=15 {
                if i == 15 {
                    tx.send(reply.clone()).unwrap();
                }
                let color = if i == 14 { 240 } else { 110 };
                sink.write_frame(&vec![color; 320 * 240 * 4], i * 10_000_000 / 60, 166667)?;
            }
            let clip = rx.try_recv().unwrap();
            let file = TestFile::new("truncate-retry");
            // Seed with oversized garbage bytes; export truncates and writes a clean MP4.
            std::fs::write(&file.0, vec![0xAAu8; 512 * 1024]).unwrap();
            let info = clip.export(&file.0, &AtomicBool::new(false))?;
            assert!(info.size_bytes < 512 * 1024);
            verify_mp4(&file.0, 15, 60, false).unwrap();
            Ok(())
        })
        .unwrap();
    }
}
