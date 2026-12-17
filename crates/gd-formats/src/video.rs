//! Videos: the engine's `TheoraVideoPlayer` (Engine.dll) plays Ogg files of one Theora video stream and one
//! Vorbis audio stream; the stock ones (`video/intro.ogg`, `gdx1/video/gdx1_intro.ogg`) also carry an Ogg Skeleton
//! stream and are 1920 x 1080 (frame 1920 x 1088), 24 fps, 4:2:0, with 48 kHz stereo Vorbis. Only that container
//! and those two codecs are read ([`Video`]): one `anvil_codec::ogg::Reader` demuxes the file in [`CHUNK`]s, the
//! first Theora stream goes to [`crate::theora`] and the first Vorbis stream to `anvil_codec::vorbis`; other streams
//! (Skeleton) are skipped. Fail-closed: a frame above [`MAX_PIXELS`], audio of more than two channels, a broken
//! header or a broken video packet ends the video; a damaged audio packet is dropped (libvorbis skips it as well).
//!
//! Subtitles (`TheoraVideoPlayer::Play`): `<video without extension>.txt`, one `<seconds>=<text>` line each (the
//! seconds read by `atof`, the text UTF-8); a line without `=` is skipped ([`subtitles`]).
use crate::theora::{self, FrameKind};
use anvil_codec::{ogg, vorbis};
use anvil_platform::error::{Context, Result};
use anvil_platform::fs::File;
use anvil_platform::{bail, ensure, err};
use anvil_platform::{borrow::ToOwned, format, string::String, vec, vec::Vec};

/// The largest frame accepted (4K UHD; the stock videos are 1920 x 1088).
pub const MAX_PIXELS: u64 = 3840 * 2160;

/// File bytes read at a time.
const CHUNK: usize = 64 << 10;

#[derive(PartialEq)]
pub enum Event {
    /// A new picture ([`Video::picture_rgba`]) that shows until `time` seconds; `false` for a dropped frame (the
    /// picture is unchanged).
    Frame { time: f64, new: bool },
    /// A packet's interleaved samples ([`Video::samples`]; [`Video::audio`]: channels, rate).
    Audio,
}

/// An Ogg Theora + Vorbis file read as it plays (module doc).
pub struct Video {
    file: File,
    offset: u64,
    ogg: ogg::Reader,
    eof: bool,
    /// The Theora stream's serial and decoder.
    theora: Option<(u32, theora::Decoder)>,
    vorbis: Option<Vorbis>,
}

struct Vorbis {
    serial: u32,
    dec: vorbis::Decoder,
    /// The comment and setup headers are read.
    ready: bool,
    /// One packet's interleaved samples (`max_frames * channels`), the last `len` of them valid.
    buf: Vec<f32>,
    len: usize,
}

impl Video {
    pub fn open(path: &str) -> Result<Self> {
        let file = File::open(path).with_context(|| format!("open ", path))?;
        Ok(Video {
            file,
            offset: 0,
            ogg: ogg::Reader::new(),
            eof: false,
            theora: None,
            vorbis: None,
        })
    }

    /// The picture size, once the Theora headers are read.
    pub fn picture_size(&self) -> Option<(u32, u32)> {
        let (_, d) = self.theora.as_ref().filter(|(_, d)| d.is_ready())?;
        Some(d.picture_size())
    }

    /// Channels and rate, once the Vorbis headers are read.
    pub fn audio(&self) -> Option<(u8, u32)> {
        let v = self.vorbis.as_ref().filter(|v| v.ready)?;
        Some((v.dec.channels() as u8, v.dec.rate()))
    }

    /// The samples of the last [`Event::Audio`], valid until the next [`Video::step`].
    pub fn samples(&self) -> &[f32] {
        debug_assert!(self.vorbis.is_some());
        // SAFETY: an audio event comes only from a Vorbis stream (above).
        let v = unsafe { self.vorbis.as_ref().unwrap_unchecked() };
        &v.buf[..v.len]
    }

    /// The current picture as RGBA rows of `picture_size().0 * 4` bytes; only after an [`Event::Frame`].
    pub fn picture_rgba(&self, out: &mut [u8]) {
        debug_assert!(self.picture_size().is_some());
        // SAFETY: a frame event comes only from a decoder that read its headers (above).
        let (_, d) = unsafe { self.theora.as_ref().unwrap_unchecked() };
        d.picture_rgba(out, d.picture_size().0 as usize * 4);
    }

    pub fn step(&mut self) -> Result<Option<Event>> {
        let Self {
            file,
            offset,
            ogg,
            eof,
            theora,
            vorbis,
        } = self;
        loop {
            let Some(p) = ogg.next_packet() else {
                if *eof {
                    return Ok(None);
                }
                let n = file.read_at(ogg.spare(CHUNK), *offset)?;
                *offset += n as u64;
                ogg.wrote(n);
                *eof = n == 0;
                continue;
            };
            if p.bos {
                if theora.is_none() && p.data.starts_with(b"\x80theora") {
                    *theora = Some((p.serial, theora::Decoder::new(MAX_PIXELS)));
                } else if vorbis.is_none() && vorbis::is_ident(p.data) {
                    let dec = vorbis::Decoder::new(p.data).map_err(|e| err!("vorbis: ", e))?;
                    let channels = dec.channels();
                    ensure!(
                        (1..=2).contains(&channels),
                        "vorbis: ",
                        channels,
                        " channels"
                    );
                    *vorbis = Some(Vorbis {
                        serial: p.serial,
                        buf: vec![0.0; dec.max_frames() * channels],
                        len: 0,
                        dec,
                        ready: false,
                    });
                    continue;
                }
            }
            if let Some((serial, d)) = theora
                && *serial == p.serial
            {
                if !d.is_ready() {
                    d.decode_header(p.data)?;
                    continue;
                }
                let kind = d.decode_frame(p.data)?;
                if p.granule >= 0 {
                    d.resync(p.granule);
                }
                return Ok(Some(Event::Frame {
                    time: d.frame_time(),
                    new: !matches!(kind, FrameKind::Duplicate),
                }));
            }
            if let Some(v) = vorbis
                && v.serial == p.serial
            {
                if !v.ready {
                    v.ready = v.dec.header(p.data).map_err(|e| err!("vorbis: ", e))?;
                    continue;
                }
                if let Ok(frames) = v.dec.decode(p.data, &mut v.buf)
                    && frames > 0
                {
                    v.len = frames * v.dec.channels();
                    return Ok(Some(Event::Audio));
                }
            }
        }
    }
}

pub fn subtitles(text: &str) -> Vec<(f32, String)> {
    text.lines()
        .filter_map(|l| {
            let (t, s) = l.split_once('=')?;
            Some((
                crate::util::atof(t) as f32,
                s.trim_end_matches('\r').to_owned(),
            ))
        })
        .collect()
}

/// Opens a video by its engine path (`video/intro.ogg`) under the install `root`, each path component matched
/// ignoring case (the install ships `video/Intro.ogg`); the engine opens it relative to the install, not through
/// the archives, so a mod cannot replace it.
pub fn find(root: &str, path: &str) -> Result<String> {
    let mut at = root.to_owned();
    for part in path.split(['/', '\\']).filter(|p| !p.is_empty()) {
        let entries = anvil_platform::fs::read_dir(&at).with_context(|| format!("reading ", at))?;
        match entries
            .into_iter()
            .find(|e| e.name.eq_ignore_ascii_case(part))
        {
            Some(e) => at = anvil_platform::path::join(&at, &e.name),
            None => bail!("video not found: ", path),
        }
    }
    Ok(at)
}
