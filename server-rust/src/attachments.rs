use agent_core::AgentAttachment;
use base64::alphabet;
use base64::engine::{DecodePaddingMode, GeneralPurpose, GeneralPurposeConfig};
use base64::Engine as _;

const STANDARD: GeneralPurpose = GeneralPurpose::new(
    &alphabet::STANDARD,
    GeneralPurposeConfig::new().with_decode_allow_trailing_bits(true),
);
const STANDARD_NO_PAD: GeneralPurpose = GeneralPurpose::new(
    &alphabet::STANDARD,
    GeneralPurposeConfig::new()
        .with_decode_allow_trailing_bits(true)
        .with_decode_padding_mode(DecodePaddingMode::RequireNone)
        .with_encode_padding(false),
);

const MAX_IMAGE_BYTES: usize = 10 << 20;

fn base64_error_text(error: &base64::DecodeError) -> String {
    match error {
        base64::DecodeError::InvalidByte(offset, _)
        | base64::DecodeError::InvalidLastSymbol(offset, _) => {
            format!("illegal base64 data at input byte {offset}")
        }
        base64::DecodeError::InvalidLength(_) | base64::DecodeError::InvalidPadding => {
            "illegal base64 data at input byte 0".to_string()
        }
    }
}

fn parse_image_data(mime_type: &str, data: &str) -> Result<(String, String), String> {
    let data = data.trim().to_string();
    if data.is_empty() {
        return Err("missing image data".into());
    }
    let mut mime = mime_type.trim().to_lowercase();
    let mut b64 = if let Some(rest) = data.strip_prefix("data:") {
        let mut parts = rest.splitn(2, ',');
        let meta = parts.next().unwrap_or_default();
        let Some(payload) = parts.next() else {
            return Err("invalid data URL".into());
        };
        if let Some((before, _)) = meta.split_once(';') {
            if mime.is_empty() {
                mime = before.to_string();
            }
        } else if mime.is_empty() {
            mime = meta.to_string();
        }
        payload.to_string()
    } else {
        data
    };
    if mime == "image/jpg" {
        mime = "image/jpeg".into();
    }
    if mime.is_empty() {
        mime = "image/png".into();
    }
    if !matches!(
        mime.as_str(),
        "image/png" | "image/jpeg" | "image/webp" | "image/gif"
    ) {
        return Err(format!("unsupported mime type {mime:?}"));
    }
    b64.retain(|ch| !matches!(ch, '\n' | '\r' | ' ' | '\t'));
    Ok((mime, b64))
}

pub(crate) fn normalize_user_attachments(
    attachments: &[AgentAttachment],
) -> Result<Vec<AgentAttachment>, String> {
    if attachments.is_empty() {
        return Ok(Vec::new());
    }
    let mut out = Vec::with_capacity(attachments.len());
    for (index, attachment) in attachments.iter().enumerate() {
        let typ = if attachment.kind.trim().is_empty() {
            "image".to_string()
        } else {
            attachment.kind.trim().to_lowercase()
        };
        if typ != "image" {
            return Err(format!(
                "attachments[{index}]: unsupported type {:?}",
                attachment.kind
            ));
        }
        let (mime, data) = parse_image_data(&attachment.mime_type, &attachment.data)
            .map_err(|error| format!("attachments[{index}]: {error}"))?;
        let raw = STANDARD
            .decode(&data)
            .or_else(|_| STANDARD_NO_PAD.decode(&data))
            .map_err(|error| {
                format!(
                    "attachments[{index}]: invalid base64: {}",
                    base64_error_text(&error)
                )
            })?;
        if raw.is_empty() {
            return Err(format!("attachments[{index}]: empty image data"));
        }
        if raw.len() > MAX_IMAGE_BYTES {
            return Err(format!(
                "attachments[{index}]: image exceeds {MAX_IMAGE_BYTES} bytes"
            ));
        }
        out.push(AgentAttachment {
            kind: "image".into(),
            name: attachment.name.clone(),
            mime_type: mime,
            data: STANDARD.encode(raw),
        });
    }
    Ok(out)
}
