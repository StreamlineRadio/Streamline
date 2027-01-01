//! Makes the plugin as large as one that brings decoders, patterns and a scripting language.

use regex::Regex;
use symphonia::core::formats::FormatOptions;
use symphonia::core::io::{MediaSourceStream, ReadOnlySource};
use symphonia::core::meta::MetadataOptions;
use symphonia::core::probe::Hint;

pub fn use_everything(text: &str) {
    let source = ReadOnlySource::new(std::io::Cursor::new(text.as_bytes().to_vec()));
    let stream = MediaSourceStream::new(Box::new(source), Default::default());
    let (formats, metadata) = (FormatOptions::default(), MetadataOptions::default());
    if let Ok(mut probed) =
        symphonia::default::get_probe().format(&Hint::new(), stream, &formats, &metadata)
    {
        let track = probed.format.default_track().unwrap().codec_params.clone();
        let mut decoder = symphonia::default::get_codecs()
            .make(&track, &Default::default())
            .unwrap();
        while let Ok(packet) = probed.format.next_packet() {
            let _ = decoder.decode(&packet);
        }
    }
    let is_match = Regex::new(text).is_ok_and(|pattern| pattern.is_match(text));
    let sum = rhai::Engine::new().eval::<i64>(text);
    println!("{is_match} {sum:?}");
}
