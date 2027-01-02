//! System audio over WASAPI: loopback capture of the default speakers (what the PC plays) and
//! shared-mode playback on the default speakers.
//!
//! Capture converts the endpoint's mix format to interleaved signed 16-bit little-endian PCM at the
//! mix format's sample rate and channel count. Playback accepts the same PCM layout and asks
//! WASAPI to convert it to the device format (`AUDCLNT_STREAMFLAGS_AUTOCONVERTPCM`).

use std::ffi::c_void;

use windows::Win32::Foundation::{RPC_E_CHANGED_MODE, S_FALSE, S_OK};
use windows::Win32::Media::Audio::{
    AUDCLNT_BUFFERFLAGS_SILENT, AUDCLNT_SHAREMODE_SHARED, AUDCLNT_STREAMFLAGS_AUTOCONVERTPCM,
    AUDCLNT_STREAMFLAGS_LOOPBACK, AUDCLNT_STREAMFLAGS_SRC_DEFAULT_QUALITY, IAudioCaptureClient,
    IAudioClient, IAudioRenderClient, IMMDeviceEnumerator, MMDeviceEnumerator, WAVEFORMATEX,
    eConsole, eRender,
};
use windows::Win32::System::Com::{
    CLSCTX, CLSCTX_ALL, COINIT_MULTITHREADED, CoCreateInstance, CoInitializeEx, CoTaskMemFree,
    CoUninitialize,
};
use windows::core::{GUID, HRESULT, IUnknown, Interface};

/// Smallest supported sample rate (Hz).
pub const MIN_SAMPLE_RATE: u32 = 8_000;
/// Largest supported sample rate (Hz).
pub const MAX_SAMPLE_RATE: u32 = 192_000;
/// Largest supported channel count.
pub const MAX_CHANNELS: u8 = 2;

/// Capture layout: interleaved signed 16-bit PCM.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct CaptureFormat {
    /// Sample rate in Hz.
    pub sample_rate: u32,
    /// Channel count (1 or 2).
    pub channels: u8,
}

/// How samples are stored in a WASAPI mix format.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum SampleEncoding {
    /// 32-bit IEEE float.
    Float32,
    /// Signed 16-bit PCM.
    Pcm16,
    /// Signed 24-bit PCM, packed in 3 bytes.
    Pcm24,
    /// Signed 32-bit PCM.
    Pcm32,
}

/// A parsed WASAPI format header (`WAVEFORMATEX`, or `WAVEFORMATEXTENSIBLE` for extensible formats).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct WaveFormat {
    /// Sample rate in Hz.
    pub sample_rate: u32,
    /// Channel count (1 or 2).
    pub channels: u8,
    /// Bits per sample in the container.
    pub bits_per_sample: u16,
    /// Bytes per frame (all channels).
    pub block_align: u16,
    /// Sample encoding.
    pub encoding: SampleEncoding,
}

const WAVE_FORMAT_PCM: u16 = 1;
const WAVE_FORMAT_IEEE_FLOAT: u16 = 3;
const WAVE_FORMAT_EXTENSIBLE: u16 = 0xFFFE;
/// `KSDATAFORMAT_SUBTYPE_PCM` in GUID memory order.
const GUID_PCM: [u8; 16] = [
    0x01, 0x00, 0x00, 0x00, 0x00, 0x00, 0x10, 0x00, 0x80, 0x00, 0x00, 0xaa, 0x00, 0x38, 0x9b, 0x71,
];
/// `KSDATAFORMAT_SUBTYPE_IEEE_FLOAT` in GUID memory order.
const GUID_IEEE_FLOAT: [u8; 16] = [
    0x03, 0x00, 0x00, 0x00, 0x00, 0x00, 0x10, 0x00, 0x80, 0x00, 0x00, 0xaa, 0x00, 0x38, 0x9b, 0x71,
];

fn read_u16_le(bytes: &[u8], offset: usize) -> u16 {
    u16::from_le_bytes([bytes[offset], bytes[offset + 1]])
}

fn read_u32_le(bytes: &[u8], offset: usize) -> u32 {
    u32::from_le_bytes([
        bytes[offset],
        bytes[offset + 1],
        bytes[offset + 2],
        bytes[offset + 3],
    ])
}

/// Parses a `WAVEFORMATEX` (and, for extensible formats, the following `WAVEFORMATEXTENSIBLE`
/// fields) from its little-endian byte layout.
pub fn parse_wave_format(bytes: &[u8]) -> Result<WaveFormat, String> {
    if bytes.len() < 18 {
        return Err("audio format header is too short".into());
    }
    let format_tag = read_u16_le(bytes, 0);
    let raw_channels = read_u16_le(bytes, 2);
    let sample_rate = read_u32_le(bytes, 4);
    let block_align = read_u16_le(bytes, 12);
    let bits = read_u16_le(bytes, 14);
    let cb_size = read_u16_le(bytes, 16);
    if raw_channels == 0 || raw_channels > MAX_CHANNELS as u16 {
        return Err(format!(
            "unsupported audio channel count {raw_channels}; only mono and stereo are supported"
        ));
    }
    if !(MIN_SAMPLE_RATE..=MAX_SAMPLE_RATE).contains(&sample_rate) {
        return Err(format!(
            "unsupported audio sample rate {sample_rate} Hz (supported: {MIN_SAMPLE_RATE}-{MAX_SAMPLE_RATE})"
        ));
    }
    let effective_tag = if format_tag == WAVE_FORMAT_EXTENSIBLE {
        if cb_size < 22 || bytes.len() < 40 {
            return Err("extensible audio format header is truncated".into());
        }
        let subformat = &bytes[24..40];
        if subformat == GUID_PCM {
            WAVE_FORMAT_PCM
        } else if subformat == GUID_IEEE_FLOAT {
            WAVE_FORMAT_IEEE_FLOAT
        } else {
            return Err("unsupported extensible audio subformat".into());
        }
    } else {
        format_tag
    };
    let encoding = match (effective_tag, bits) {
        (WAVE_FORMAT_IEEE_FLOAT, 32) => SampleEncoding::Float32,
        (WAVE_FORMAT_PCM, 16) => SampleEncoding::Pcm16,
        (WAVE_FORMAT_PCM, 24) => SampleEncoding::Pcm24,
        (WAVE_FORMAT_PCM, 32) => SampleEncoding::Pcm32,
        _ => {
            return Err(format!(
                "unsupported audio sample format (tag {effective_tag}, {bits} bits)"
            ));
        }
    };
    let channels = raw_channels as u8;
    let bytes_per_sample = match encoding {
        SampleEncoding::Pcm16 => 2u16,
        SampleEncoding::Pcm24 => 3,
        SampleEncoding::Float32 | SampleEncoding::Pcm32 => 4,
    };
    let expected_align = u16::from(channels) * bytes_per_sample;
    if block_align != expected_align {
        return Err(format!(
            "audio block alignment {block_align} does not match {channels} channel(s) of {bits}-bit samples"
        ));
    }
    Ok(WaveFormat {
        sample_rate,
        channels,
        bits_per_sample: bits,
        block_align,
        encoding,
    })
}

/// Converts one normalized float sample in `[-1.0, 1.0]` to signed 16-bit PCM.
pub fn float_to_i16(sample: f32) -> i16 {
    if sample.is_nan() {
        return 0;
    }
    let scaled = (sample.clamp(-1.0, 1.0) * 32768.0).round();
    if scaled >= 32767.0 {
        32767
    } else if scaled <= -32768.0 {
        -32768
    } else {
        scaled as i16
    }
}

/// Converts interleaved samples in `format` to interleaved signed 16-bit little-endian PCM.
/// A trailing partial frame is ignored.
pub fn convert_to_pcm16(format: &WaveFormat, data: &[u8]) -> Vec<u8> {
    let frame_bytes = format.block_align as usize;
    let channels = format.channels as usize;
    let frames = data.len().checked_div(frame_bytes).unwrap_or(0);
    let mut out = Vec::with_capacity(frames * channels * 2);
    convert_to_pcm16_into(format, data, &mut out);
    out
}

/// Appends interleaved samples in `format` as signed 16-bit little-endian PCM to `out`.
pub fn convert_to_pcm16_into(format: &WaveFormat, data: &[u8], out: &mut Vec<u8>) {
    let frame_bytes = format.block_align as usize;
    let channels = format.channels as usize;
    let frames = data.len().checked_div(frame_bytes).unwrap_or(0);
    out.reserve(frames.saturating_mul(channels).saturating_mul(2));
    for frame in data.chunks_exact(frame_bytes) {
        match format.encoding {
            SampleEncoding::Pcm16 => out.extend_from_slice(frame),
            SampleEncoding::Float32 => {
                for sample in frame.as_chunks::<4>().0 {
                    let value = f32::from_le_bytes(*sample);
                    out.extend_from_slice(&float_to_i16(value).to_le_bytes());
                }
            }
            SampleEncoding::Pcm24 => {
                for sample in frame.as_chunks::<3>().0 {
                    // Sign-extend the packed 24-bit sample, then keep the top 16 bits.
                    let raw = i32::from_le_bytes([sample[0], sample[1], sample[2], 0]);
                    let raw = (raw << 8) >> 8;
                    out.extend_from_slice(&((raw >> 8) as i16).to_le_bytes());
                }
            }
            SampleEncoding::Pcm32 => {
                for sample in frame.as_chunks::<4>().0 {
                    let raw = i32::from_le_bytes(*sample);
                    out.extend_from_slice(&((raw >> 16) as i16).to_le_bytes());
                }
            }
        }
    }
}

/// Initializes COM for audio work on the calling thread. Dropping the guard uninitializes COM
/// only if this guard initialized it.
struct ComGuard {
    initialized: bool,
}

impl ComGuard {
    fn init() -> Result<Self, String> {
        // SAFETY: CoInitializeEx has no pointer preconditions; the matching CoUninitialize is
        // called in Drop on the same thread when this call initialized COM.
        let hr = unsafe { CoInitializeEx(None, COINIT_MULTITHREADED) };
        if hr == S_OK || hr == S_FALSE {
            Ok(ComGuard { initialized: true })
        } else if hr == RPC_E_CHANGED_MODE {
            // The thread already has COM initialized in another apartment model.
            Ok(ComGuard { initialized: false })
        } else {
            Err(format!("could not initialize COM for audio: {hr:?}"))
        }
    }
}

impl Drop for ComGuard {
    fn drop(&mut self) {
        if self.initialized {
            // SAFETY: balances the successful CoInitializeEx call in `init` on this thread.
            unsafe {
                CoUninitialize();
            }
        }
    }
}

/// The leading slots of `IMMDevice_Vtbl` up to `Activate`. The bindings gate the typed
/// `IMMDevice::Activate` helper on extra crate features (StructuredStorage/Variant) that this
/// crate does not enable, so this calls the same COM vtable slot directly.
#[repr(C)]
struct ImmDeviceVtblHead {
    query_interface: usize,
    add_ref: usize,
    release: usize,
    activate: unsafe extern "system" fn(
        *mut c_void,
        *const GUID,
        CLSCTX,
        *const c_void,
        *mut *mut c_void,
    ) -> HRESULT,
}

fn open_default_render_client() -> Result<IAudioClient, String> {
    let enumerator: IMMDeviceEnumerator = {
        // SAFETY: `MMDeviceEnumerator` is the class id of the built-in MMDeviceEnumerator COM
        // class; no pointers other than the static class id are passed.
        unsafe {
            CoCreateInstance::<_, IMMDeviceEnumerator>(
                &MMDeviceEnumerator,
                None::<&IUnknown>,
                CLSCTX_ALL,
            )
        }
        .map_err(|e| format!("could not create the audio device enumerator: {e}"))?
    };
    let device = {
        // SAFETY: the enumerator is a valid COM interface on this thread.
        unsafe { enumerator.GetDefaultAudioEndpoint(eRender, eConsole) }
    }
    .map_err(|e| format!("no default audio output device: {e}"))?;
    let mut raw: *mut c_void = std::ptr::null_mut();
    // SAFETY: `device` is a live COM interface; its first pointer is the IMMDevice vtable, whose
    // fourth slot (after IUnknown's three) is `Activate` with this signature. The activation
    // parameters pointer is null, as allowed by IMMDevice::Activate. `raw` receives an owned
    // IAudioClient reference on success, adopted by `from_abi` below.
    let hr = unsafe {
        let object = device.as_raw();
        let vtable = *(object as *const *const ImmDeviceVtblHead);
        ((*vtable).activate)(
            object,
            &IAudioClient::IID,
            CLSCTX_ALL,
            std::ptr::null(),
            &mut raw,
        )
    };
    if hr.is_err() {
        return Err(format!("could not open the audio output device: {hr:?}"));
    }
    // SAFETY: Activate succeeded and returned a valid IAudioClient pointer in `raw`.
    let client: IAudioClient = unsafe { windows::core::Type::from_abi(raw) }
        .map_err(|e| format!("could not open the audio output device: {e}"))?;
    Ok(client)
}

/// Loopback capture of the default speakers (system audio).
pub struct SystemAudioCapture {
    client: IAudioClient,
    capture: IAudioCaptureClient,
    format: WaveFormat,
    _com: ComGuard,
}

impl SystemAudioCapture {
    /// Opens loopback capture on the default render endpoint. COM is initialized on the calling
    /// thread and stays initialized for the lifetime of this value.
    pub fn start() -> Result<(Self, CaptureFormat), String> {
        let com = ComGuard::init()?;
        let client = open_default_render_client()?;
        let mix_ptr = {
            // SAFETY: `client` is a valid IAudioClient on this thread; GetMixFormat returns a
            // task-allocated WAVEFORMATEX that is freed below with CoTaskMemFree.
            unsafe { client.GetMixFormat() }
        }
        .map_err(|e| format!("could not read the audio format of the output device: {e}"))?;
        if mix_ptr.is_null() {
            return Err("the output device reported no audio format".into());
        }
        let parsed = {
            // SAFETY: `mix_ptr` is a non-null WAVEFORMATEX. The base structure is 18 bytes; an
            // extensible format has cbSize >= 22 and a total of 40 bytes. The bytes are read
            // before the pointer is freed below.
            unsafe {
                let cb_size = std::ptr::read_unaligned(std::ptr::addr_of!((*mix_ptr).cbSize));
                let len = if cb_size >= 22 { 40 } else { 18 };
                parse_wave_format(std::slice::from_raw_parts(mix_ptr.cast::<u8>(), len))
            }
        };
        let result = (|| -> Result<(IAudioClient, IAudioCaptureClient, WaveFormat), String> {
            let format = parsed?;
            // Shared-mode loopback capture at the mix format; 200 ms buffer.
            // SAFETY: `mix_ptr` is a valid mix-format pointer for the duration of this call and
            // remains owned by the caller until CoTaskMemFree below.
            unsafe {
                client
                    .Initialize(
                        AUDCLNT_SHAREMODE_SHARED,
                        AUDCLNT_STREAMFLAGS_LOOPBACK,
                        2_000_000,
                        0,
                        mix_ptr,
                        None,
                    )
                    .map_err(|e| format!("could not start loopback audio capture: {e}"))?;
            }
            // SAFETY: the client was initialized with a valid mix format above.
            let capture: IAudioCaptureClient = unsafe { client.GetService() }
                .map_err(|e| format!("could not open the audio capture client: {e}"))?;
            // SAFETY: the audio client is initialized on this thread.
            unsafe { client.Start() }.map_err(|e| format!("could not start audio capture: {e}"))?;
            Ok((client, capture, format))
        })();
        // SAFETY: `mix_ptr` came from GetMixFormat (CoTaskMemAlloc) and is no longer used.
        unsafe {
            CoTaskMemFree(Some(mix_ptr.cast::<c_void>()));
        }
        let (client, capture, format) = result?;
        let public = CaptureFormat {
            sample_rate: format.sample_rate,
            channels: format.channels,
        };
        Ok((
            SystemAudioCapture {
                client,
                capture,
                format,
                _com: com,
            },
            public,
        ))
    }

    /// Appends all interleaved PCM16 audio captured since the last call to `pcm`, replacing its
    /// previous contents. Uses one reusable buffer instead of one `Vec` per WASAPI packet. Never
    /// blocks; leaves `pcm` empty when no audio was played. A device error ends the capture.
    pub fn poll_pcm_into(&mut self, pcm: &mut Vec<u8>) -> Result<(), String> {
        pcm.clear();
        let mut packets = 0usize;
        loop {
            // SAFETY: the capture client is valid on this thread.
            let next = unsafe { self.capture.GetNextPacketSize() }
                .map_err(|e| format!("audio capture failed: {e}"))?;
            if next == 0 {
                break;
            }
            let mut data: *mut u8 = std::ptr::null_mut();
            let mut frames: u32 = 0;
            let mut flags: u32 = 0;
            // SAFETY: all out pointers are valid for the call.
            unsafe {
                self.capture
                    .GetBuffer(&mut data, &mut frames, &mut flags, None, None)
            }
            .map_err(|e| format!("audio capture failed: {e}"))?;
            let silent = (flags & AUDCLNT_BUFFERFLAGS_SILENT.0 as u32) != 0;
            let frame_bytes = self.format.block_align as usize;
            if silent {
                // Silent packets are converted to PCM16 too, so size the added bytes by the
                // output format (2 bytes per sample), not by the device mix format.
                let bytes = frames as usize * self.format.channels as usize * 2;
                pcm.resize(pcm.len() + bytes, 0);
            } else if frames > 0 && !data.is_null() {
                // SAFETY: WASAPI guarantees `data` points to `frames` frames in the mix format
                // while the packet is held; the data is copied before ReleaseBuffer.
                let bytes =
                    unsafe { std::slice::from_raw_parts(data, frames as usize * frame_bytes) };
                convert_to_pcm16_into(&self.format, bytes, pcm);
            }
            // SAFETY: the packet obtained by GetBuffer is released exactly once here.
            unsafe { self.capture.ReleaseBuffer(frames) }
                .map_err(|e| format!("audio capture failed: {e}"))?;
            packets += 1;
            // Do not loop forever if a driver keeps reporting packets.
            if packets >= 64 {
                break;
            }
        }
        Ok(())
    }
}

impl Drop for SystemAudioCapture {
    fn drop(&mut self) {
        // SAFETY: the audio client is valid on this thread; Stop may fail if the device is gone.
        unsafe {
            let _ = self.client.Stop();
        }
    }
}

/// Shared-mode playback of PCM16 on the default speakers.
pub struct AudioPlayer {
    client: Option<IAudioClient>,
    render: Option<IAudioRenderClient>,
    buffer_frames: u32,
    frame_bytes: usize,
    pending: Vec<u8>,
    max_pending_bytes: usize,
    open: bool,
    _com: ComGuard,
}

impl AudioPlayer {
    /// Opens playback for interleaved PCM16 at `sample_rate` and `channels`. COM is initialized on
    /// the calling thread.
    pub fn open(sample_rate: u32, channels: u8) -> Result<Self, String> {
        if channels == 0 || channels > MAX_CHANNELS {
            return Err(format!("unsupported audio channel count {channels}"));
        }
        if !(MIN_SAMPLE_RATE..=MAX_SAMPLE_RATE).contains(&sample_rate) {
            return Err(format!("unsupported audio sample rate {sample_rate} Hz"));
        }
        let com = ComGuard::init()?;
        let client = open_default_render_client()?;
        let block_align = u16::from(channels) * 2;
        let output_format = WAVEFORMATEX {
            wFormatTag: WAVE_FORMAT_PCM,
            nChannels: u16::from(channels),
            nSamplesPerSec: sample_rate,
            nAvgBytesPerSec: sample_rate * u32::from(block_align),
            nBlockAlign: block_align,
            wBitsPerSample: 16,
            cbSize: 0,
        };
        // Shared mode, 200 ms buffer, WASAPI converts to the device format itself.
        // SAFETY: `output_format` is a valid WAVEFORMATEX on the stack for the call.
        unsafe {
            client
                .Initialize(
                    AUDCLNT_SHAREMODE_SHARED,
                    AUDCLNT_STREAMFLAGS_AUTOCONVERTPCM
                        | AUDCLNT_STREAMFLAGS_SRC_DEFAULT_QUALITY,
                    2_000_000,
                    0,
                    &output_format,
                    None,
                )
                .map_err(|e| {
                    format!("could not open audio playback at {sample_rate} Hz, {channels} channel(s): {e}")
                })?;
        }
        // SAFETY: the client was initialized above on this thread.
        let buffer_frames = unsafe { client.GetBufferSize() }
            .map_err(|e| format!("could not read the audio playback buffer size: {e}"))?;
        // SAFETY: the client was initialized above on this thread.
        let render: IAudioRenderClient = unsafe { client.GetService() }
            .map_err(|e| format!("could not open the audio render client: {e}"))?;
        // SAFETY: the audio client is initialized on this thread.
        unsafe { client.Start() }.map_err(|e| format!("could not start audio playback: {e}"))?;
        let frame_bytes = usize::from(block_align);
        let max_pending_bytes = (sample_rate as usize * frame_bytes / 1000 * 400).max(frame_bytes);
        Ok(AudioPlayer {
            client: Some(client),
            render: Some(render),
            buffer_frames,
            frame_bytes,
            pending: Vec::new(),
            max_pending_bytes,
            open: true,
            _com: com,
        })
    }

    /// Queues interleaved PCM16 bytes. Never blocks; if the buffer is full the oldest audio is
    /// dropped so latency cannot grow without bound.
    pub fn push(&mut self, pcm: &[u8]) {
        if !self.open || pcm.is_empty() {
            return;
        }
        self.pending.extend_from_slice(pcm);
        // Keep whole frames; drop oldest frames beyond the backlog limit.
        let max = self.max_pending_bytes;
        if self.pending.len() > max {
            let excess = self.pending.len() - max;
            let drop_bytes = excess.div_ceil(self.frame_bytes) * self.frame_bytes;
            let drop_bytes = drop_bytes.min(self.pending.len());
            self.pending.drain(..drop_bytes);
        }
        self.pump();
    }

    fn pump(&mut self) {
        let (Some(client), Some(render)) = (self.client.as_ref(), self.render.as_ref()) else {
            return;
        };
        loop {
            let available_frames = self.pending.len() / self.frame_bytes;
            if available_frames == 0 {
                break;
            }
            // SAFETY: the render client is valid on this thread.
            let padding = match unsafe { client.GetCurrentPadding() } {
                Ok(padding) => padding,
                Err(_) => {
                    self.close();
                    return;
                }
            };
            let free = self.buffer_frames.saturating_sub(padding) as usize;
            if free == 0 {
                break;
            }
            let frames = available_frames.min(free) as u32;
            let bytes = frames as usize * self.frame_bytes;
            // SAFETY: GetBuffer returns a writable buffer for `frames` frames while held; the
            // copy stays inside it and ReleaseBuffer hands the frames to WASAPI.
            let result = unsafe {
                match render.GetBuffer(frames) {
                    Ok(buffer) if !buffer.is_null() => {
                        std::ptr::copy_nonoverlapping(self.pending.as_ptr(), buffer, bytes);
                        render.ReleaseBuffer(frames, 0)
                    }
                    Ok(_) => Err(windows::core::Error::from(
                        windows::Win32::Foundation::E_FAIL,
                    )),
                    Err(e) => Err(e),
                }
            };
            match result {
                Ok(()) => {
                    self.pending.drain(..bytes);
                }
                Err(_) => {
                    self.close();
                    return;
                }
            }
        }
    }

    /// True while playback is open.
    pub fn is_open(&self) -> bool {
        self.open
    }

    fn close(&mut self) {
        self.open = false;
        self.pending.clear();
        if let Some(client) = self.client.take() {
            // SAFETY: the audio client is valid on this thread; Stop may fail if the device is gone.
            unsafe {
                let _ = client.Stop();
            }
        }
        self.render = None;
    }
}

impl Drop for AudioPlayer {
    fn drop(&mut self) {
        self.close();
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn base_header(tag: u16, channels: u16, rate: u32, bits: u16, block_align: u16) -> Vec<u8> {
        let mut bytes = vec![0u8; 18];
        bytes[0..2].copy_from_slice(&tag.to_le_bytes());
        bytes[2..4].copy_from_slice(&channels.to_le_bytes());
        bytes[4..8].copy_from_slice(&rate.to_le_bytes());
        bytes[8..12].copy_from_slice(&(rate * u32::from(block_align)).to_le_bytes());
        bytes[12..14].copy_from_slice(&block_align.to_le_bytes());
        bytes[14..16].copy_from_slice(&bits.to_le_bytes());
        bytes[16..18].copy_from_slice(&0u16.to_le_bytes());
        bytes
    }

    fn extensible(subformat: [u8; 16], channels: u16, rate: u32, bits: u16) -> Vec<u8> {
        let block_align = channels * bits.div_ceil(8);
        let mut bytes = base_header(WAVE_FORMAT_EXTENSIBLE, channels, rate, bits, block_align);
        bytes[16..18].copy_from_slice(&22u16.to_le_bytes());
        bytes.extend_from_slice(&bits.to_le_bytes()); // wValidBitsPerSample
        bytes.extend_from_slice(&0u32.to_le_bytes()); // dwChannelMask
        bytes.extend_from_slice(&subformat);
        assert_eq!(bytes.len(), 40);
        bytes
    }

    #[test]
    fn parses_pcm16_header() {
        let bytes = base_header(WAVE_FORMAT_PCM, 2, 48_000, 16, 4);
        let format = parse_wave_format(&bytes).expect("format");
        assert_eq!(
            format,
            WaveFormat {
                sample_rate: 48_000,
                channels: 2,
                bits_per_sample: 16,
                block_align: 4,
                encoding: SampleEncoding::Pcm16,
            }
        );
    }

    #[test]
    fn parses_extensible_float_and_24_bit_pcm() {
        let float = extensible(GUID_IEEE_FLOAT, 2, 48_000, 32);
        let format = parse_wave_format(&float).expect("float format");
        assert_eq!(format.encoding, SampleEncoding::Float32);
        assert_eq!(format.block_align, 8);

        let pcm24 = extensible(GUID_PCM, 1, 44_100, 24);
        let format = parse_wave_format(&pcm24).expect("pcm24 format");
        assert_eq!(format.encoding, SampleEncoding::Pcm24);
        assert_eq!(format.block_align, 3);
    }

    #[test]
    fn rejects_unsupported_formats() {
        let mut too_many_channels = base_header(WAVE_FORMAT_PCM, 6, 48_000, 16, 12);
        assert!(parse_wave_format(&too_many_channels).is_err());
        too_many_channels[2..4].copy_from_slice(&2u16.to_le_bytes());
        assert!(parse_wave_format(&too_many_channels[..17]).is_err());

        let low_rate = base_header(WAVE_FORMAT_PCM, 2, 4_000, 16, 4);
        assert!(parse_wave_format(&low_rate).is_err());
        let bad_align = base_header(WAVE_FORMAT_PCM, 2, 48_000, 16, 6);
        assert!(parse_wave_format(&bad_align).is_err());
        let eight_bit = base_header(WAVE_FORMAT_PCM, 1, 48_000, 8, 1);
        assert!(parse_wave_format(&eight_bit).is_err());

        let mut truncated_ext = extensible(GUID_PCM, 2, 48_000, 16);
        truncated_ext.truncate(30);
        assert!(parse_wave_format(&truncated_ext).is_err());
        let unknown_sub = extensible([0u8; 16], 2, 48_000, 16);
        assert!(parse_wave_format(&unknown_sub).is_err());
    }

    #[test]
    fn float_to_i16_scales_and_clamps() {
        assert_eq!(float_to_i16(0.0), 0);
        assert_eq!(float_to_i16(0.5), 16384);
        assert_eq!(float_to_i16(-0.5), -16384);
        assert_eq!(float_to_i16(1.0), 32767);
        assert_eq!(float_to_i16(-1.0), -32768);
        assert_eq!(float_to_i16(9.0), 32767);
        assert_eq!(float_to_i16(-9.0), -32768);
        assert_eq!(float_to_i16(f32::NAN), 0);
    }

    #[test]
    fn converts_float_stereo_to_pcm16() {
        let format = WaveFormat {
            sample_rate: 48_000,
            channels: 2,
            bits_per_sample: 32,
            block_align: 8,
            encoding: SampleEncoding::Float32,
        };
        let mut input = Vec::new();
        for sample in [0.0f32, 1.0, -1.0, 0.5] {
            input.extend_from_slice(&sample.to_le_bytes());
        }
        // A trailing partial frame is ignored.
        input.extend_from_slice(&[1, 2, 3]);
        let out = convert_to_pcm16(&format, &input);
        let samples: Vec<i16> = out
            .as_chunks::<2>()
            .0
            .iter()
            .map(|pair| i16::from_le_bytes(*pair))
            .collect();
        assert_eq!(samples, vec![0, 32767, -32768, 16384]);
    }

    #[test]
    fn converts_packed_24_bit_and_32_bit_pcm() {
        let format24 = WaveFormat {
            sample_rate: 48_000,
            channels: 1,
            bits_per_sample: 24,
            block_align: 3,
            encoding: SampleEncoding::Pcm24,
        };
        // 0x7FFFFF (max positive) and 0x800000 (min negative).
        let input = [0xFF, 0xFF, 0x7F, 0x00, 0x00, 0x80];
        let out = convert_to_pcm16(&format24, &input);
        let samples: Vec<i16> = out
            .as_chunks::<2>()
            .0
            .iter()
            .map(|pair| i16::from_le_bytes(*pair))
            .collect();
        assert_eq!(samples, vec![32767, -32768]);

        let format32 = WaveFormat {
            sample_rate: 48_000,
            channels: 1,
            bits_per_sample: 32,
            block_align: 4,
            encoding: SampleEncoding::Pcm32,
        };
        let mut input = Vec::new();
        input.extend_from_slice(&i32::MAX.to_le_bytes());
        input.extend_from_slice(&i32::MIN.to_le_bytes());
        input.extend_from_slice(&0i32.to_le_bytes());
        let out = convert_to_pcm16(&format32, &input);
        let samples: Vec<i16> = out
            .as_chunks::<2>()
            .0
            .iter()
            .map(|pair| i16::from_le_bytes(*pair))
            .collect();
        assert_eq!(samples, vec![32767, -32768, 0]);
    }

    #[test]
    fn pcm16_passes_through_unchanged() {
        let format = WaveFormat {
            sample_rate: 48_000,
            channels: 2,
            bits_per_sample: 16,
            block_align: 4,
            encoding: SampleEncoding::Pcm16,
        };
        let input = [1u8, 2, 3, 4, 5, 6, 7, 8];
        assert_eq!(convert_to_pcm16(&format, &input), input.to_vec());
    }

    #[test]
    fn wave_format_ex_header_is_18_bytes() {
        assert_eq!(std::mem::size_of::<WAVEFORMATEX>(), 18);
    }
}
