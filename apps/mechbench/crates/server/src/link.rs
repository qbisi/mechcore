//! Builds `#doc=<base64url>` deep-links for opening a layout, match, or
//! compact replay directly in `mechbench` (local server or static WASM page).

use std::{
    fmt::Write as _,
    fs,
    io::{self, Read as _, Write as _},
    path::PathBuf,
};

use flate2::{
    Compression,
    write::{DeflateEncoder, GzEncoder},
};

const DEFAULT_BASE_URL: &str = "http://127.0.0.1:3100";
const DEFAULT_STDIN_NAME: &str = "stdin.yaml";
const MAX_LINK_INPUT_BYTES: usize = 64 * 1024 * 1024;

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum LinkInput {
    File(PathBuf),
    Stdin,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum LinkCodec {
    DeflateRaw,
    Gzip,
    Raw,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct LinkOptions {
    pub input: LinkInput,
    pub base_url: String,
    pub name: Option<String>,
    pub seed: Option<i32>,
    pub round: Option<usize>,
    pub autoplay: Option<bool>,
    pub codec: LinkCodec,
}

#[derive(Debug, PartialEq, Eq)]
pub enum LinkCommand {
    Help(String),
    Run(LinkOptions),
}

pub fn link_usage() -> String {
    "\
Usage: mechbench link <file | -> [options]

Encodes a layout/match YAML (or small .grbr) into a `#doc=` URL that opens
directly in any mechbench web server or static WASM page.

Options:
  --base <url>         Base URL of mechbench (default: http://127.0.0.1:3100)
  --name <filename>    Override document filename (default: basename of <file>,
                       or stdin.yaml when reading from `-`)
  --seed <i32>         Optional simulation seed
  --round <index>      Initial 0-based round index
  --autoplay <bool>    Override autoplay (1/0/true/false)
  --gzip               Compress payload with gzip instead of raw deflate
  --raw                Encode uncompressed bytes and append raw=1
  -h, --help           Show this help"
        .to_owned()
}

fn parse_bool_flag(raw: &str, flag: &str) -> Result<bool, String> {
    match raw.trim().to_ascii_lowercase().as_str() {
        "1" | "true" | "yes" => Ok(true),
        "0" | "false" | "no" => Ok(false),
        _ => Err(format!(
            "invalid {flag} value {raw:?} (expected 0, 1, true, or false)"
        )),
    }
}

#[allow(clippy::too_many_lines, reason = "flat CLI flag match")]
pub fn parse_link_args<I: Iterator<Item = String>>(mut args: I) -> Result<LinkCommand, String> {
    let mut input: Option<LinkInput> = None;
    let mut base_url = DEFAULT_BASE_URL.to_owned();
    let mut name: Option<String> = None;
    let mut seed: Option<i32> = None;
    let mut round: Option<usize> = None;
    let mut autoplay: Option<bool> = None;
    let mut codec = LinkCodec::DeflateRaw;
    let mut codec_explicit = false;
    let mut positional_only = false;

    while let Some(arg) = args.next() {
        if !positional_only && arg == "--" {
            positional_only = true;
            continue;
        }
        if !positional_only && (arg == "-h" || arg == "--help") {
            return Ok(LinkCommand::Help(link_usage()));
        }
        if !positional_only && arg.starts_with("--") {
            let (flag, inline_val) = match arg.split_once('=') {
                Some((k, v)) => (k, Some(v.to_owned())),
                None => (arg.as_str(), None),
            };
            let take_val =
                |inline: Option<String>, args: &mut I, err: &str| -> Result<String, String> {
                    inline.or_else(|| args.next()).ok_or_else(|| err.to_owned())
                };
            match flag {
                "--base" => {
                    let raw = take_val(inline_val, &mut args, "--base requires a URL")?;
                    if raw.trim().is_empty() {
                        return Err("--base URL must not be empty".to_owned());
                    }
                    raw.trim().clone_into(&mut base_url);
                }
                "--name" => {
                    let raw = take_val(inline_val, &mut args, "--name requires a filename")?;
                    if raw.trim().is_empty() {
                        return Err("--name must not be empty".to_owned());
                    }
                    name = Some(raw.trim().to_owned());
                }
                "--seed" => {
                    let raw = take_val(inline_val, &mut args, "--seed requires an integer")?;
                    seed = Some(
                        raw.parse::<i32>()
                            .map_err(|err| format!("invalid --seed {raw:?}: {err}"))?,
                    );
                }
                "--round" => {
                    let raw = take_val(
                        inline_val,
                        &mut args,
                        "--round requires a non-negative integer",
                    )?;
                    round = Some(
                        raw.parse::<usize>()
                            .map_err(|err| format!("invalid --round {raw:?}: {err}"))?,
                    );
                }
                "--autoplay" => {
                    let raw = take_val(
                        inline_val,
                        &mut args,
                        "--autoplay requires a boolean (0/1/true/false)",
                    )?;
                    autoplay = Some(parse_bool_flag(&raw, "--autoplay")?);
                }
                "--gzip" => {
                    if inline_val.is_some() {
                        return Err("--gzip does not take a value".to_owned());
                    }
                    if codec_explicit && codec != LinkCodec::Gzip {
                        return Err("--gzip cannot be combined with --raw".to_owned());
                    }
                    codec = LinkCodec::Gzip;
                    codec_explicit = true;
                }
                "--raw" => {
                    if inline_val.is_some() {
                        return Err("--raw does not take a value".to_owned());
                    }
                    if codec_explicit && codec != LinkCodec::Raw {
                        return Err("--raw cannot be combined with --gzip".to_owned());
                    }
                    codec = LinkCodec::Raw;
                    codec_explicit = true;
                }
                _ => {
                    return Err(format!("unknown argument {arg:?}\n\n{}", link_usage()));
                }
            }
            continue;
        }
        if !positional_only && arg.starts_with('-') && arg != "-" {
            return Err(format!("unknown argument {arg:?}\n\n{}", link_usage()));
        }
        if input.is_some() {
            return Err(format!(
                "unexpected extra input {arg:?}\n\n{}",
                link_usage()
            ));
        }
        input = Some(if arg == "-" {
            LinkInput::Stdin
        } else {
            LinkInput::File(PathBuf::from(arg))
        });
    }

    let Some(input) = input else {
        return Err(format!(
            "missing required <file | -> input\n\n{}",
            link_usage()
        ));
    };

    Ok(LinkCommand::Run(LinkOptions {
        input,
        base_url,
        name,
        seed,
        round,
        autoplay,
        codec,
    }))
}

pub fn run_link(opts: &LinkOptions) -> Result<String, String> {
    let bytes = read_input_bytes(&opts.input)?;
    build_link_url(&bytes, opts)
}

fn read_input_bytes(input: &LinkInput) -> Result<Vec<u8>, String> {
    let mut buf = Vec::new();
    match input {
        LinkInput::File(path) => {
            let file = fs::File::open(path)
                .map_err(|err| format!("failed to open {}: {err}", path.display()))?;
            let mut limited = file.take((MAX_LINK_INPUT_BYTES + 1) as u64);
            limited
                .read_to_end(&mut buf)
                .map_err(|err| format!("failed to read {}: {err}", path.display()))?;
        }
        LinkInput::Stdin => {
            let mut limited = io::stdin().take((MAX_LINK_INPUT_BYTES + 1) as u64);
            limited
                .read_to_end(&mut buf)
                .map_err(|err| format!("failed to read stdin: {err}"))?;
        }
    }
    if buf.len() > MAX_LINK_INPUT_BYTES {
        return Err(format!(
            "input exceeds maximum size of {MAX_LINK_INPUT_BYTES} bytes"
        ));
    }
    if buf.is_empty() {
        return Err("input document is empty".to_owned());
    }
    Ok(buf)
}

pub fn build_link_url(bytes: &[u8], opts: &LinkOptions) -> Result<String, String> {
    let payload = match opts.codec {
        LinkCodec::DeflateRaw => {
            let mut encoder = DeflateEncoder::new(Vec::new(), Compression::best());
            encoder
                .write_all(bytes)
                .map_err(|err| format!("failed to deflate payload: {err}"))?;
            encoder
                .finish()
                .map_err(|err| format!("failed to finish deflate stream: {err}"))?
        }
        LinkCodec::Gzip => {
            let mut encoder = GzEncoder::new(Vec::new(), Compression::best());
            encoder
                .write_all(bytes)
                .map_err(|err| format!("failed to gzip payload: {err}"))?;
            encoder
                .finish()
                .map_err(|err| format!("failed to finish gzip stream: {err}"))?
        }
        LinkCodec::Raw => bytes.to_vec(),
    };

    let base = opts
        .base_url
        .split_once('#')
        .map_or(opts.base_url.as_str(), |(prefix, _)| prefix);
    let doc_name = opts.name.clone().unwrap_or_else(|| match &opts.input {
        LinkInput::File(path) => path
            .file_name()
            .and_then(|n| n.to_str())
            .filter(|n| !n.is_empty())
            .unwrap_or(DEFAULT_STDIN_NAME)
            .to_owned(),
        LinkInput::Stdin => DEFAULT_STDIN_NAME.to_owned(),
    });

    let mut url = String::with_capacity(base.len() + payload.len() * 4 / 3 + 64);
    url.push_str(base);
    url.push_str("#doc=");
    url.push_str(&encode_base64url(&payload));
    url.push_str("&name=");
    url.push_str(&percent_encode(&doc_name));
    if let Some(seed) = opts.seed {
        let _ = write!(url, "&seed={seed}");
    }
    if let Some(round) = opts.round {
        let _ = write!(url, "&round={round}");
    }
    if let Some(autoplay) = opts.autoplay {
        url.push_str(if autoplay {
            "&autoplay=1"
        } else {
            "&autoplay=0"
        });
    }
    if opts.codec == LinkCodec::Raw {
        url.push_str("&raw=1");
    }
    Ok(url)
}

pub fn encode_base64url(bytes: &[u8]) -> String {
    const TABLE: &[u8; 64] = b"ABCDEFGHIJKLMNOPQRSTUVWXYZabcdefghijklmnopqrstuvwxyz0123456789-_";
    let mut out = String::with_capacity(bytes.len().div_ceil(3) * 4);
    let (chunks, remainder) = bytes.as_chunks::<3>();
    for chunk in chunks {
        let n = (u32::from(chunk[0]) << 16) | (u32::from(chunk[1]) << 8) | u32::from(chunk[2]);
        out.push(TABLE[((n >> 18) & 0x3f) as usize] as char);
        out.push(TABLE[((n >> 12) & 0x3f) as usize] as char);
        out.push(TABLE[((n >> 6) & 0x3f) as usize] as char);
        out.push(TABLE[(n & 0x3f) as usize] as char);
    }
    match remainder {
        [a] => {
            let n = u32::from(*a) << 16;
            out.push(TABLE[((n >> 18) & 0x3f) as usize] as char);
            out.push(TABLE[((n >> 12) & 0x3f) as usize] as char);
        }
        [a, b] => {
            let n = (u32::from(*a) << 16) | (u32::from(*b) << 8);
            out.push(TABLE[((n >> 18) & 0x3f) as usize] as char);
            out.push(TABLE[((n >> 12) & 0x3f) as usize] as char);
            out.push(TABLE[((n >> 6) & 0x3f) as usize] as char);
        }
        _ => {}
    }
    out
}

fn percent_encode(input: &str) -> String {
    const HEX: &[u8; 16] = b"0123456789ABCDEF";
    let mut out = String::with_capacity(input.len());
    for byte in input.bytes() {
        if byte.is_ascii_alphanumeric() || matches!(byte, b'-' | b'_' | b'.' | b'~') {
            out.push(byte as char);
        } else {
            out.push('%');
            out.push(HEX[(byte >> 4) as usize] as char);
            out.push(HEX[(byte & 0x0f) as usize] as char);
        }
    }
    out
}

#[cfg(test)]
mod tests {
    use flate2::read::{DeflateDecoder, GzDecoder};

    use super::*;

    fn parse(args: &[&str]) -> Result<LinkCommand, String> {
        parse_link_args(args.iter().map(|s| (*s).to_owned()))
    }

    fn decode_base64url(s: &str) -> Vec<u8> {
        let mut out = Vec::new();
        let mut buf: u32 = 0;
        let mut bits: u8 = 0;
        for byte in s.bytes() {
            let val = match byte {
                b'A'..=b'Z' => byte - b'A',
                b'a'..=b'z' => byte - b'a' + 26,
                b'0'..=b'9' => byte - b'0' + 52,
                b'-' => 62,
                b'_' => 63,
                other => panic!("unexpected base64url byte {other}"),
            };
            buf = (buf << 6) | u32::from(val);
            bits += 6;
            if bits >= 8 {
                bits -= 8;
                out.push(((buf >> bits) & 0xff) as u8);
            }
        }
        out
    }

    #[test]
    fn encodes_rfc4648_base64url_vectors() {
        assert_eq!(encode_base64url(b""), "");
        assert_eq!(encode_base64url(b"f"), "Zg");
        assert_eq!(encode_base64url(b"fo"), "Zm8");
        assert_eq!(encode_base64url(b"foo"), "Zm9v");
        assert_eq!(encode_base64url(b"\xfb\xff\xfe"), "-__-");
    }

    #[test]
    fn parses_link_options_and_defaults() {
        assert_eq!(
            parse(&["layout.yaml"]),
            Ok(LinkCommand::Run(LinkOptions {
                input: LinkInput::File(PathBuf::from("layout.yaml")),
                base_url: DEFAULT_BASE_URL.to_owned(),
                name: None,
                seed: None,
                round: None,
                autoplay: None,
                codec: LinkCodec::DeflateRaw,
            }))
        );
        assert_eq!(
            parse(&[
                "-",
                "--base=https://qbisi.github.io/mechcore/",
                "--name",
                "debug match.yaml",
                "--seed",
                "-7",
                "--round=2",
                "--autoplay",
                "1",
                "--gzip",
            ]),
            Ok(LinkCommand::Run(LinkOptions {
                input: LinkInput::Stdin,
                base_url: "https://qbisi.github.io/mechcore/".to_owned(),
                name: Some("debug match.yaml".to_owned()),
                seed: Some(-7),
                round: Some(2),
                autoplay: Some(true),
                codec: LinkCodec::Gzip,
            }))
        );
        assert!(matches!(parse(&["--help"]), Ok(LinkCommand::Help(_))));
        assert!(parse(&[]).is_err());
        assert!(parse(&["a.yaml", "b.yaml"]).is_err());
        assert!(parse(&["a.yaml", "--gzip", "--raw"]).is_err());
        assert!(parse(&["a.yaml", "--autoplay", "maybe"]).is_err());
    }

    #[test]
    fn builds_deflate_raw_gzip_and_raw_links() {
        let sample = b"schema: mechcore.layout\nround: 1\nunits: []\n";

        let deflate_url = build_link_url(
            sample,
            &LinkOptions {
                input: LinkInput::File(PathBuf::from("dir/my layout.yaml")),
                base_url: "http://127.0.0.1:3100/#stale".to_owned(),
                name: None,
                seed: Some(42),
                round: Some(3),
                autoplay: Some(true),
                codec: LinkCodec::DeflateRaw,
            },
        )
        .unwrap();
        let (base, hash) = deflate_url.split_once('#').unwrap();
        assert_eq!(base, "http://127.0.0.1:3100/");
        assert!(hash.contains("&name=my%20layout.yaml"));
        assert!(hash.contains("&seed=42&round=3&autoplay=1"));
        assert!(!hash.contains("&raw=1"));
        let doc_val = hash
            .strip_prefix("doc=")
            .unwrap()
            .split('&')
            .next()
            .unwrap();
        let compressed = decode_base64url(doc_val);
        let mut inflated = Vec::new();
        DeflateDecoder::new(compressed.as_slice())
            .read_to_end(&mut inflated)
            .unwrap();
        assert_eq!(inflated, sample);

        let gzip_url = build_link_url(
            sample,
            &LinkOptions {
                input: LinkInput::Stdin,
                base_url: "http://127.0.0.1:3100".to_owned(),
                name: None,
                seed: None,
                round: None,
                autoplay: Some(false),
                codec: LinkCodec::Gzip,
            },
        )
        .unwrap();
        let (_, gzip_hash) = gzip_url.split_once('#').unwrap();
        assert!(gzip_hash.contains("&name=stdin.yaml&autoplay=0"));
        let gzip_doc = gzip_hash
            .strip_prefix("doc=")
            .unwrap()
            .split('&')
            .next()
            .unwrap();
        let gzip_bytes = decode_base64url(gzip_doc);
        assert_eq!(&gzip_bytes[..2], &[0x1f, 0x8b]);
        let mut gunzipped = Vec::new();
        GzDecoder::new(gzip_bytes.as_slice())
            .read_to_end(&mut gunzipped)
            .unwrap();
        assert_eq!(gunzipped, sample);

        let raw_url = build_link_url(
            sample,
            &LinkOptions {
                input: LinkInput::Stdin,
                base_url: "http://127.0.0.1:3100".to_owned(),
                name: Some("plain.yaml".to_owned()),
                seed: None,
                round: None,
                autoplay: None,
                codec: LinkCodec::Raw,
            },
        )
        .unwrap();
        let (_, raw_hash) = raw_url.split_once('#').unwrap();
        assert!(raw_hash.ends_with("&raw=1"));
        let raw_doc = raw_hash
            .strip_prefix("doc=")
            .unwrap()
            .split('&')
            .next()
            .unwrap();
        assert_eq!(decode_base64url(raw_doc), sample);
    }
}
