//! Sound file decoding: a file's samples as interleaved f32 frames, one [`Decoder`] per playing stream. WAVs are
//! read straight out of the file's bytes (`gd_formats::wav`: integer PCM and float, as the stock files are); `.ogg`
//! files demux through `ogg_nrp` and decode through lewton, a packet at a time (as `gd_formats::video` does).
use super::cache::SoundFile;
use crate::prelude::*;
use alloc::sync::Arc;
use core::ops::Range;
use gd_formats::wav::{self, Encoding};
use lewton::audio::{PreviousWindowRight, read_audio_packet_generic};
use lewton::header::{
    IdentHeader, SetupHeader, read_header_comment, read_header_ident, read_header_setup,
};
use lewton::samples::InterleavedSamples;
use ogg_nrp::{OggDemuxer, PacketOut};

/// Container bytes handed to the demuxer at a time.
const CHUNK: usize = 16 << 10;

pub(crate) struct Decoder {
    channels: u16,
    rate: u32,
    kind: Kind,
}

enum Kind {
    Wav {
        bytes: Arc<[u8]>,
        encoding: Encoding,
        at: usize,
        end: usize,
    },
    Ogg {
        reader: Box<OggReader>,
        packet: Vec<f32>,
        at: usize,
    },
}

impl Decoder {
    pub(crate) fn new(file: &SoundFile) -> Option<Decoder> {
        if let Some(w) = wav::parse(&file.bytes) {
            let Range { start, end } = w.data;
            return Some(Decoder {
                channels: w.channels,
                rate: w.rate,
                kind: Kind::Wav {
                    bytes: file.bytes.clone(),
                    encoding: w.encoding,
                    at: start,
                    end,
                },
            });
        }
        let mut reader = OggReader {
            bytes: file.bytes.clone(),
            pos: 0,
            eof: false,
            demux: OggDemuxer::new(),
            serial: None,
            ident: None,
            comment: false,
            setup: None,
            window: PreviousWindowRight::new(),
        };
        while reader.setup.is_none() {
            reader.step()?;
        }
        let ident = reader.ident.as_ref()?;
        let (channels, rate) = (ident.audio_channels as u16, ident.audio_sample_rate);
        (channels > 0 && rate > 0).then(|| Decoder {
            channels,
            rate,
            kind: Kind::Ogg {
                reader: Box::new(reader),
                packet: Vec::new(),
                at: 0,
            },
        })
    }

    pub(crate) fn channels(&self) -> u16 {
        self.channels
    }

    pub(crate) fn rate(&self) -> u32 {
        self.rate
    }
}

impl Iterator for Decoder {
    type Item = f32;

    #[inline]
    fn next(&mut self) -> Option<f32> {
        match &mut self.kind {
            Kind::Wav {
                bytes,
                encoding,
                at,
                end,
            } => {
                let w = encoding.width();
                if *at >= *end {
                    return None;
                }
                let s = encoding.sample(&bytes[*at..*at + w]);
                *at += w;
                Some(s)
            }
            Kind::Ogg { reader, packet, at } => {
                while *at == packet.len() {
                    // A damaged packet ends the stream, like the end of the file.
                    *packet = reader.next_samples()?;
                    *at = 0;
                }
                let s = packet[*at];
                *at += 1;
                Some(s)
            }
        }
    }

    fn size_hint(&self) -> (usize, Option<usize>) {
        match &self.kind {
            Kind::Wav {
                encoding, at, end, ..
            } => {
                let n = (end - at) / encoding.width();
                (n, Some(n))
            }
            Kind::Ogg { .. } => (0, None),
        }
    }
}

/// An Ogg Vorbis stream read out of the file's bytes: the first Vorbis stream's three headers, then its audio.
struct OggReader {
    bytes: Arc<[u8]>,
    pos: usize,
    eof: bool,
    demux: OggDemuxer,
    serial: Option<i32>,
    ident: Option<IdentHeader>,
    comment: bool,
    setup: Option<SetupHeader>,
    window: PreviousWindowRight,
}

impl OggReader {
    /// Handles the next packet: `Some(samples)` for an audio packet (maybe none, for a header or the first
    /// audio packet), `None` at the end of the stream or on a broken header.
    fn step(&mut self) -> Option<Vec<f32>> {
        loop {
            let Some((serial, out)) = self.demux.next_packet() else {
                if self.pos < self.bytes.len() {
                    let end = (self.pos + CHUNK).min(self.bytes.len());
                    self.demux.write(&self.bytes[self.pos..end]);
                    self.pos = end;
                    if end == self.bytes.len() {
                        self.demux.mark_eof();
                        self.eof = true;
                    }
                } else if !self.eof {
                    self.demux.mark_eof();
                    self.eof = true;
                } else {
                    return None;
                }
                continue;
            };
            let PacketOut::Packet(p) = out else {
                continue;
            };
            let bytes = p.packet;
            if self.serial.is_none() && p.bos() && bytes.starts_with(b"\x01vorbis") {
                self.serial = Some(serial);
            }
            if self.serial != Some(serial) {
                continue;
            }
            let Some(ident) = &self.ident else {
                self.ident = Some(read_header_ident(bytes).ok()?);
                return Some(Vec::new());
            };
            if !self.comment {
                read_header_comment(bytes).ok()?;
                self.comment = true;
                return Some(Vec::new());
            }
            let Some(setup) = &self.setup else {
                let blocks = (ident.blocksize_0, ident.blocksize_1);
                self.setup = Some(read_header_setup(bytes, ident.audio_channels, blocks).ok()?);
                return Some(Vec::new());
            };
            if bytes.is_empty() {
                continue;
            }
            // A damaged packet ends the stream, like the end of the file.
            let s: InterleavedSamples<f32> =
                read_audio_packet_generic(ident, setup, bytes, &mut self.window).ok()?;
            return Some(s.samples);
        }
    }

    fn next_samples(&mut self) -> Option<Vec<f32>> {
        loop {
            let s = self.step()?;
            if !s.is_empty() {
                return Some(s);
            }
        }
    }
}
