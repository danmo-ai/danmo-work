//! Image attachments for the composer.
//!
//! The backend takes inline base64 image attachments, so the shell only needs
//! to read a file, sniff the mime type and encode it. A tiny base64 encoder
//! keeps the native crate dependency-free.

const BASE64: &[u8; 64] = b"ABCDEFGHIJKLMNOPQRSTUVWXYZabcdefghijklmnopqrstuvwxyz0123456789+/";

/// Inline image attachment, ready to be posted with a session or a turn.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Attachment {
    pub name: String,
    pub mime: String,
    pub data: String,
    pub bytes: usize,
}

impl Attachment {
    pub fn from_path(path: &str) -> Result<Self, String> {
        let path = path.trim();
        if path.is_empty() {
            return Err("请输入图片路径".to_owned());
        }
        let mime =
            image_mime(path).ok_or_else(|| "只支持 png / jpg / webp / gif 图片".to_owned())?;
        let raw = std::fs::read(path).map_err(|error| format!("读取文件失败：{error}"))?;
        if raw.is_empty() {
            return Err("文件是空的".to_owned());
        }
        let name = std::path::Path::new(path)
            .file_name()
            .and_then(|name| name.to_str())
            .unwrap_or("image")
            .to_owned();
        Ok(Self {
            name,
            mime: mime.to_owned(),
            data: encode_base64(&raw),
            bytes: raw.len(),
        })
    }

    pub fn size_label(&self) -> String {
        if self.bytes >= 1024 * 1024 {
            format!("{:.1} MB", self.bytes as f64 / (1024.0 * 1024.0))
        } else {
            format!("{:.0} KB", (self.bytes as f64 / 1024.0).max(1.0))
        }
    }
}

pub fn image_mime(path: &str) -> Option<&'static str> {
    let ext = std::path::Path::new(path)
        .extension()
        .and_then(|ext| ext.to_str())?
        .to_ascii_lowercase();
    match ext.as_str() {
        "png" => Some("image/png"),
        "jpg" | "jpeg" => Some("image/jpeg"),
        "webp" => Some("image/webp"),
        "gif" => Some("image/gif"),
        _ => None,
    }
}

/// Standard base64 with padding, no line breaks.
pub fn encode_base64(input: &[u8]) -> String {
    let mut out = String::with_capacity(input.len().div_ceil(3) * 4);
    for chunk in input.chunks(3) {
        let b0 = chunk[0] as u32;
        let b1 = chunk.get(1).copied().unwrap_or(0) as u32;
        let b2 = chunk.get(2).copied().unwrap_or(0) as u32;
        let triple = (b0 << 16) | (b1 << 8) | b2;
        out.push(BASE64[((triple >> 18) & 0x3f) as usize] as char);
        out.push(BASE64[((triple >> 12) & 0x3f) as usize] as char);
        if chunk.len() > 1 {
            out.push(BASE64[((triple >> 6) & 0x3f) as usize] as char);
        } else {
            out.push('=');
        }
        if chunk.len() > 2 {
            out.push(BASE64[(triple & 0x3f) as usize] as char);
        } else {
            out.push('=');
        }
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn encodes_rfc4648_vectors() {
        assert_eq!(encode_base64(b""), "");
        assert_eq!(encode_base64(b"f"), "Zg==");
        assert_eq!(encode_base64(b"fo"), "Zm8=");
        assert_eq!(encode_base64(b"foo"), "Zm9v");
        assert_eq!(encode_base64(b"foob"), "Zm9vYg==");
        assert_eq!(encode_base64(b"fooba"), "Zm9vYmE=");
        assert_eq!(encode_base64(b"foobar"), "Zm9vYmFy");
    }

    #[test]
    fn maps_image_extensions() {
        assert_eq!(image_mime("/tmp/a.PNG"), Some("image/png"));
        assert_eq!(image_mime("/tmp/a.jpeg"), Some("image/jpeg"));
        assert_eq!(image_mime("/tmp/a.webp"), Some("image/webp"));
        assert_eq!(image_mime("/tmp/a.gif"), Some("image/gif"));
        assert_eq!(image_mime("/tmp/a.txt"), None);
        assert_eq!(image_mime("/tmp/a"), None);
    }

    #[test]
    fn reads_a_real_file() {
        let dir = std::env::temp_dir().join("danmo-native-attach-test");
        std::fs::create_dir_all(&dir).unwrap();
        let path = dir.join("pixel.png");
        std::fs::write(&path, b"foo").unwrap();
        let attachment = Attachment::from_path(path.to_str().unwrap()).unwrap();
        assert_eq!(attachment.name, "pixel.png");
        assert_eq!(attachment.mime, "image/png");
        assert_eq!(attachment.data, "Zm9v");
        assert_eq!(attachment.bytes, 3);

        assert!(Attachment::from_path("/definitely/missing.png").is_err());
    }
}

/// Decode standard base64 (with padding) back to bytes.
pub fn decode_base64(input: &str) -> Result<Vec<u8>, String> {
    fn value(ch: u8) -> Result<u32, String> {
        match ch {
            b'A'..=b'Z' => Ok((ch - b'A') as u32),
            b'a'..=b'z' => Ok((ch - b'a' + 26) as u32),
            b'0'..=b'9' => Ok((ch - b'0' + 52) as u32),
            b'+' => Ok(62),
            b'/' => Ok(63),
            _ => Err(format!("invalid base64 byte: {ch}")),
        }
    }
    let clean: Vec<u8> = input.bytes().filter(|b| !b.is_ascii_whitespace()).collect();
    let mut out = Vec::with_capacity(clean.len() / 4 * 3);
    for chunk in clean.chunks(4) {
        let mut acc: u32 = 0;
        let mut pad = 0;
        for (i, ch) in chunk.iter().enumerate() {
            if *ch == b'=' {
                pad += 1;
                acc <<= 6;
            } else {
                acc = (acc << 6) | value(*ch)?;
            }
            let _ = i;
        }
        if chunk.len() < 4 {
            return Err("truncated base64".to_owned());
        }
        out.push((acc >> 16) as u8);
        if pad < 2 {
            out.push((acc >> 8) as u8);
        }
        if pad < 1 {
            out.push(acc as u8);
        }
    }
    Ok(out)
}

#[cfg(test)]
mod decode_tests {
    use super::*;

    #[test]
    fn round_trip() {
        for sample in [
            b"".as_slice(),
            b"f",
            b"fo",
            b"foo",
            b"foob",
            b"fooba",
            b"foobar",
        ] {
            let encoded = encode_base64(sample);
            assert_eq!(decode_base64(&encoded).unwrap(), sample);
        }
    }
}
