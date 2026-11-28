//! Saves a voiceprint from a reading (any 16 kHz WAV/FLAC), for testing the apps without speaking.
//!
//!     cargo run --release -p dicte-speaker --example enroll -- <reading.wav> <speaker models> <voiceprint.bin>
use std::path::Path;

use dicte_speaker::VoiceModel;

fn main() {
    use symphonia::core::{audio::SampleBuffer, codecs::DecoderOptions, formats::FormatOptions, io::MediaSourceStream, meta::MetadataOptions, probe::Hint};
    let args: Vec<String> = std::env::args().collect();
    let path = Path::new(&args[1]);
    let mss = MediaSourceStream::new(Box::new(std::fs::File::open(path).unwrap()), Default::default());
    let mut hint = Hint::new();
    if let Some(e) = path.extension().and_then(|e| e.to_str()) {
        hint.with_extension(e);
    }
    let mut format = symphonia::default::get_probe().format(&hint, mss, &FormatOptions::default(), &MetadataOptions::default()).unwrap().format;
    let track = format.default_track().unwrap().clone();
    let mut dec = symphonia::default::get_codecs().make(&track.codec_params, &DecoderOptions::default()).unwrap();
    let mut pcm = Vec::new();
    while let Ok(p) = format.next_packet() {
        let buf = dec.decode(&p).unwrap();
        let mut sb = SampleBuffer::<f32>::new(buf.capacity() as u64, *buf.spec());
        sb.copy_interleaved_ref(buf);
        pcm.extend_from_slice(sb.samples());
    }
    let model = VoiceModel::load(Path::new(&args[2])).unwrap();
    let e = model.enroll(&pcm).unwrap();
    e.voiceprint.save(Path::new(&args[3])).unwrap();
    println!("saved: {:.0} s of speech, consistency {:.2}", e.speech_seconds, e.consistency);
}