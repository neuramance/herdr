use std::path::PathBuf;

use tracing::{info, warn};

#[cfg(windows)]
use crate::protocol::ClientInputEvent;
use crate::protocol::MAX_CLIPBOARD_IMAGE_PAYLOAD;
use crate::protocol::{ClientClipboardImageTarget, ClientMessage};

use super::{write_to_server, ClientError};

pub(super) fn write_remote_image_to_server(
    stream: &mut impl super::ClientMessageSink,
    target: ClientClipboardImageTarget,
    image: crate::platform::ClipboardImage,
    source: &'static str,
) -> Result<(), ClientError> {
    if image.bytes.len() > MAX_CLIPBOARD_IMAGE_PAYLOAD {
        warn!(
            bytes = image.bytes.len(),
            max = MAX_CLIPBOARD_IMAGE_PAYLOAD,
            source,
            "local image is too large to bridge"
        );
        return Ok(());
    }

    info!(
        bytes = image.bytes.len(),
        extension = image.extension,
        source,
        "bridging local image to server"
    );
    write_to_server(
        stream,
        &ClientMessage::ClipboardImage {
            target,
            extension: image.extension.to_owned(),
            data: image.bytes,
        },
    )
    .map_err(ClientError::ConnectionLost)
}

pub(super) fn client_remote_image_paste_key(
    config: &crate::config::Config,
) -> Option<(crossterm::event::KeyCode, crossterm::event::KeyModifiers)> {
    match config.remote_image_paste_key() {
        Ok(key) => key,
        Err(diagnostic) => {
            warn!(diagnostic = %diagnostic, "local remote image paste key config diagnostic");
            None
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(super) enum TerminalDropImageBridge {
    Disabled,
    EphemeralOnly,
    AllLocalFiles,
}

pub(super) fn endpoint_accepts_local_images(
    remote_client_process: bool,
    endpoint_id: &super::endpoint::ClientEndpointId,
    active_surface_available: bool,
) -> bool {
    active_surface_available && (remote_client_process || !endpoint_id.is_local())
}

pub(super) fn terminal_drop_image_bridge(
    remote_client_process: bool,
    endpoint_id: &super::endpoint::ClientEndpointId,
    active_surface_available: bool,
) -> TerminalDropImageBridge {
    if !active_surface_available {
        return TerminalDropImageBridge::Disabled;
    }
    if remote_client_process || !endpoint_id.is_local() {
        return TerminalDropImageBridge::AllLocalFiles;
    }
    if cfg!(target_os = "macos") {
        TerminalDropImageBridge::EphemeralOnly
    } else {
        TerminalDropImageBridge::Disabled
    }
}

#[cfg(unix)]
pub(super) fn should_bridge_clipboard_image_paste(
    data: &[u8],
    is_remote_client: bool,
    remote_image_paste_key: Option<(crossterm::event::KeyCode, crossterm::event::KeyModifiers)>,
) -> bool {
    if !is_remote_client {
        return false;
    }
    if data == b"\x1b[200~\x1b[201~" {
        return true;
    }

    let Some(remote_image_paste_key) = remote_image_paste_key else {
        return false;
    };

    let events = crate::raw_input::parse_framed_input(data);
    matches!(
        events.as_slice(),
        [crate::raw_input::RawInputEvent::Key(key)]
            if key.kind == crossterm::event::KeyEventKind::Press
                && crate::config::terminal_key_matches_combo(key, remote_image_paste_key)
    )
}

#[cfg(windows)]
pub(super) fn should_bridge_clipboard_image_events(
    events: &[ClientInputEvent],
    is_remote_client: bool,
    remote_image_paste_key: Option<(crossterm::event::KeyCode, crossterm::event::KeyModifiers)>,
) -> bool {
    if !is_remote_client {
        return false;
    }
    if matches!(events, [ClientInputEvent::Paste { text }] if text.is_empty()) {
        return true;
    }

    let Some(remote_image_paste_key) = remote_image_paste_key else {
        return false;
    };
    matches!(
        events,
        [event]
            if matches!(
                event.to_raw_input_event(),
                crate::raw_input::RawInputEvent::Key(key)
                    if key.kind == crossterm::event::KeyEventKind::Press
                        && crate::config::terminal_key_matches_combo(
                            &key,
                            remote_image_paste_key,
                        )
            )
    )
}

#[cfg(unix)]
pub(super) fn read_image_file_from_terminal_drop(
    data: &[u8],
    bridge: TerminalDropImageBridge,
) -> Option<crate::platform::ClipboardImage> {
    read_image_file_from_terminal_drop_in_temp_dir(data, bridge, &std::env::temp_dir())
}

#[cfg(unix)]
pub(super) fn read_image_file_from_terminal_drop_in_temp_dir(
    data: &[u8],
    bridge: TerminalDropImageBridge,
    temp_dir: &std::path::Path,
) -> Option<crate::platform::ClipboardImage> {
    let (path, extension) = image_path_from_terminal_drop_in_temp_dir(data, bridge, temp_dir)?;
    read_image_file(path, extension)
}

#[cfg(windows)]
pub(super) fn read_image_file_from_client_events(
    events: &[ClientInputEvent],
    bridge: TerminalDropImageBridge,
) -> Option<crate::platform::ClipboardImage> {
    if bridge == TerminalDropImageBridge::Disabled {
        return None;
    }
    let [ClientInputEvent::Paste { text }] = events else {
        return None;
    };
    let text = normalized_terminal_drop_text(text)?;
    let (path, extension) = image_path_from_drop_text(
        strip_matching_path_quotes(text),
        bridge,
        &std::env::temp_dir(),
    )?;
    read_image_file(path, extension)
}

fn read_image_file(
    path: PathBuf,
    extension: &'static str,
) -> Option<crate::platform::ClipboardImage> {
    let metadata = match std::fs::metadata(&path) {
        Ok(metadata) => metadata,
        Err(error) => {
            if error.kind() != std::io::ErrorKind::NotFound {
                warn!(
                    path = %path.display(),
                    error = %error,
                    "failed to stat dropped image file"
                );
            }
            return None;
        }
    };
    if !metadata.is_file() {
        return None;
    }

    let file = match std::fs::File::open(&path) {
        Ok(file) => file,
        Err(error) => {
            if error.kind() != std::io::ErrorKind::NotFound {
                warn!(
                    path = %path.display(),
                    error = %error,
                    "failed to open dropped image file"
                );
            }
            return None;
        }
    };
    let bytes =
        match crate::platform::read_limited_reader(file, MAX_CLIPBOARD_IMAGE_PAYLOAD).ok()? {
            crate::platform::LimitedRead::Complete(bytes) => bytes,
            crate::platform::LimitedRead::Empty => return None,
            crate::platform::LimitedRead::Oversized => {
                warn!(
                    max = MAX_CLIPBOARD_IMAGE_PAYLOAD,
                    "local image file drop is too large to bridge"
                );
                return None;
            }
        };

    Some(crate::platform::ClipboardImage { bytes, extension })
}

#[cfg(unix)]
fn image_path_from_terminal_drop_in_temp_dir(
    data: &[u8],
    bridge: TerminalDropImageBridge,
    temp_dir: &std::path::Path,
) -> Option<(PathBuf, &'static str)> {
    if bridge == TerminalDropImageBridge::Disabled {
        return None;
    }
    let bytes = bracketed_paste_payload(data).unwrap_or(data);
    let text = std::str::from_utf8(bytes).ok()?;
    let text = normalized_terminal_drop_text(text)?;
    let text = strip_matching_path_quotes(text);
    if !text.starts_with('/') {
        return None;
    }
    let text = unescape_terminal_drop_path(text);
    image_path_from_drop_text(&text, bridge, temp_dir)
}

fn normalized_terminal_drop_text(text: &str) -> Option<&str> {
    let text = text.trim_end_matches(['\r', '\n', ' ']);
    (!text.is_empty() && !text.contains(['\r', '\n'])).then_some(text)
}

fn image_path_from_drop_text(
    text: &str,
    bridge: TerminalDropImageBridge,
    temp_dir: &std::path::Path,
) -> Option<(PathBuf, &'static str)> {
    if bridge == TerminalDropImageBridge::Disabled {
        return None;
    }
    let path = PathBuf::from(text);
    if !path.is_absolute() {
        return None;
    }
    if bridge == TerminalDropImageBridge::EphemeralOnly
        && !is_macos_temporary_items_path(&path, temp_dir)
    {
        return None;
    }
    let extension = recognized_image_extension(path.extension()?.to_str()?)?;
    Some((path, extension))
}

fn normal_components_after_root(path: &std::path::Path) -> Option<Vec<&std::ffi::OsStr>> {
    let mut components = path.components();
    if !matches!(components.next(), Some(std::path::Component::RootDir)) {
        return None;
    }
    let mut parts = Vec::new();
    for component in components {
        match component {
            std::path::Component::Normal(part) => parts.push(part),
            std::path::Component::CurDir => {}
            _ => return None,
        }
    }
    Some(parts)
}

fn strip_private_var<'a>(parts: &'a [&'a std::ffi::OsStr]) -> &'a [&'a std::ffi::OsStr] {
    match parts {
        [first, second, ..] if *first == "private" && *second == "var" => &parts[1..],
        _ => parts,
    }
}

pub(super) fn is_macos_temporary_items_path(
    path: &std::path::Path,
    temp_dir: &std::path::Path,
) -> bool {
    let Some(path_parts) = normal_components_after_root(path) else {
        return false;
    };
    let path_parts = strip_private_var(&path_parts);
    if matches!(
        path_parts,
        [var, folders, bucket, hash, t, temp_items, _, ..]
            if *var == "var"
                && *folders == "folders"
                && !bucket.is_empty()
                && !hash.is_empty()
                && *t == "T"
                && *temp_items == "TemporaryItems"
    ) {
        return true;
    }
    let Some(temp_parts) = normal_components_after_root(temp_dir) else {
        return false;
    };
    let temp_parts = strip_private_var(&temp_parts);
    path_parts.len() >= temp_parts.len() + 2
        && path_parts.starts_with(temp_parts)
        && path_parts[temp_parts.len()] == "TemporaryItems"
}

#[cfg(unix)]
fn bracketed_paste_payload(data: &[u8]) -> Option<&[u8]> {
    const START: &[u8] = b"\x1b[200~";
    const END: &[u8] = b"\x1b[201~";
    data.strip_prefix(START)?.strip_suffix(END)
}

fn strip_matching_path_quotes(text: &str) -> &str {
    if text.len() < 2 {
        return text;
    }

    let bytes = text.as_bytes();
    match (bytes.first(), bytes.last()) {
        (Some(b'\''), Some(b'\'')) | (Some(b'"'), Some(b'"')) => &text[1..text.len() - 1],
        _ => text,
    }
}

#[cfg(unix)]
fn unescape_terminal_drop_path(text: &str) -> std::borrow::Cow<'_, str> {
    if !text.contains('\\') {
        return std::borrow::Cow::Borrowed(text);
    }
    let mut unescaped = String::with_capacity(text.len());
    let mut chars = text.chars();
    while let Some(ch) = chars.next() {
        if ch == '\\' {
            if let Some(escaped) = chars.next() {
                unescaped.push(escaped);
            } else {
                unescaped.push(ch);
            }
        } else {
            unescaped.push(ch);
        }
    }
    std::borrow::Cow::Owned(unescaped)
}

fn recognized_image_extension(extension: &str) -> Option<&'static str> {
    if extension.eq_ignore_ascii_case("png") {
        Some("png")
    } else if extension.eq_ignore_ascii_case("jpg") || extension.eq_ignore_ascii_case("jpeg") {
        Some("jpg")
    } else if extension.eq_ignore_ascii_case("gif") {
        Some("gif")
    } else if extension.eq_ignore_ascii_case("webp") {
        Some("webp")
    } else if extension.eq_ignore_ascii_case("bmp") {
        Some("bmp")
    } else {
        None
    }
}
