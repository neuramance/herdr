//! Optional sparse delivery of a completely recomputed pane surface.

use base64::{engine::general_purpose::STANDARD_NO_PAD, Engine as _};
use serde::{Deserialize, Serialize};

use super::{CellData, PaneSurfaceFrame, PaneSurfacePatchRow, ServerMessage};

mod decode;

pub(crate) const CAPABILITY: &str = "surface_delta";
pub(crate) const MESSAGE_KIND: &str = "endpoint.surface-delta.v1";
pub(crate) const MAX_SPANS: usize = 4096;

// This binary layout is frozen with MESSAGE_KIND, independently of the v1 core.
#[derive(Serialize, Deserialize)]
pub(crate) struct SurfaceDelta<S, R = Vec<PaneSurfacePatchRow>, P = GridUpdate> {
    pub(crate) base_projection_revision: u64,
    pub(crate) base_surface_revision: u64,
    pub(crate) surface: S,
    pub(crate) rows: R,
    pub(crate) popup_cells: Option<P>,
}

#[derive(Serialize, Deserialize)]
pub(crate) enum GridUpdate {
    Patch(Vec<PaneSurfacePatchRow>),
    Replace(Vec<CellData>),
}

#[cfg(test)]
pub(crate) fn decode(data: &str) -> Result<SurfaceDelta<PaneSurfaceFrame>, String> {
    decode::decode(data, None)
}

pub(crate) fn decode_for(
    data: &str,
    expected: (u16, u16),
) -> Result<SurfaceDelta<PaneSurfaceFrame>, String> {
    decode::decode(data, Some(expected))
}

pub(crate) fn apply_rows(cells: &mut [CellData], width: u16, rows: &[PaneSurfacePatchRow]) {
    for row in rows {
        let start = usize::from(row.y) * usize::from(width) + usize::from(row.x);
        cells[start..start + row.cells.len()].clone_from_slice(&row.cells);
    }
}

#[derive(Serialize)]
struct CellSpan<'a> {
    x: u16,
    y: u16,
    cells: &'a [CellData],
}

#[derive(Serialize)]
enum GridUpdateRef<'a> {
    Patch(Vec<CellSpan<'a>>),
    Replace(&'a [CellData]),
}

#[inline]
pub(super) fn bincode_varint_len(v: u64) -> usize {
    if v <= 250 {
        1
    } else if v <= u64::from(u16::MAX) {
        3
    } else if v <= u64::from(u32::MAX) {
        5
    } else {
        9
    }
}

#[inline]
fn bincode_cell_len(cell: &CellData) -> usize {
    let sym_len = cell.symbol.len();
    bincode_varint_len(sym_len as u64)
        + sym_len
        + bincode_varint_len(u64::from(cell.fg))
        + bincode_varint_len(u64::from(cell.bg))
        + bincode_varint_len(u64::from(cell.modifier))
        + 1
        + match cell.hyperlink {
            None => 1,
            Some(index) => 1 + bincode_varint_len(u64::from(index)),
        }
}

#[inline]
fn bincode_cells_vec_len(cells: &[CellData]) -> usize {
    bincode_varint_len(cells.len() as u64) + cells.iter().map(bincode_cell_len).sum::<usize>()
}

#[inline]
fn bincode_span_len(x: u16, y: u16, cells: &[CellData]) -> usize {
    bincode_varint_len(u64::from(x))
        + bincode_varint_len(u64::from(y))
        + bincode_cells_vec_len(cells)
}

pub(super) fn endpoint_control_encoded_len(kind: &'static str, data_len: usize) -> usize {
    let empty_len = encoded_size(&ServerMessage::EndpointControl {
        kind: kind.into(),
        data: String::new(),
    })
    .unwrap_or(0);
    empty_len
        .saturating_sub(1)
        .saturating_add(bincode_varint_len(data_len as u64))
        .saturating_add(data_len)
}

fn delta_control_encoded_len(data_len: usize) -> usize {
    static EMPTY_OVERHEAD: std::sync::OnceLock<usize> = std::sync::OnceLock::new();
    let overhead = *EMPTY_OVERHEAD
        .get_or_init(|| endpoint_control_encoded_len(MESSAGE_KIND, 0).saturating_sub(1));
    overhead
        .saturating_add(bincode_varint_len(data_len as u64))
        .saturating_add(data_len)
}

#[cfg(test)]
fn changed_rows<'a>(
    last: &[CellData],
    next: &'a [CellData],
    width: u16,
    full_size: usize,
) -> Result<Option<Vec<CellSpan<'a>>>, String> {
    let mut cached = Some(full_size);
    let mut compute = || Ok(full_size);
    changed_rows_lazy(last, next, width, usize::MAX, &mut cached, &mut compute)
}

fn changed_rows_lazy<'a>(
    last: &[CellData],
    next: &'a [CellData],
    width: u16,
    max_encoded: usize,
    full_size_cell: &mut Option<usize>,
    compute_full_size: &mut impl FnMut() -> Result<usize, String>,
) -> Result<Option<Vec<CellSpan<'a>>>, String> {
    let mut rows = Vec::new();
    if width == 0 {
        return Ok(Some(rows));
    }
    let min_full_size = match *full_size_cell {
        Some(v) => v,
        None => next.len().saturating_mul(6),
    };
    let mut size = 0usize;
    for (y, (old_row, new_row)) in last
        .chunks(usize::from(width))
        .zip(next.chunks(usize::from(width)))
        .enumerate()
    {
        let mut x = 0;
        while x < new_row.len() {
            if old_row[x] == new_row[x] {
                x += 1;
                continue;
            }
            let start = x;
            while x < new_row.len() && old_row[x] != new_row[x] {
                x += 1;
            }
            let slice = &new_row[start..x];
            size += bincode_span_len(start as u16, y as u16, slice);
            if rows.len() == MAX_SPANS {
                return Ok(None);
            }
            let Some(b64_size) = base64::encoded_len(size, false) else {
                return Ok(None);
            };
            if b64_size >= max_encoded {
                return Ok(None);
            }
            if b64_size >= min_full_size {
                let full_size = match *full_size_cell {
                    Some(v) => v,
                    None => {
                        let v = compute_full_size()?;
                        *full_size_cell = Some(v);
                        v
                    }
                };
                if b64_size >= full_size {
                    return Ok(None);
                }
            }
            rows.push(CellSpan {
                x: start as u16,
                y: y as u16,
                cells: slice,
            });
        }
    }
    Ok(Some(rows))
}

fn encoded_size(value: &impl Serialize) -> Result<usize, String> {
    let mut writer = bincode::enc::write::SizeWriter::default();
    bincode::serde::encode_into_writer(value, &mut writer, bincode::config::standard())
        .map_err(|error| error.to_string())?;
    Ok(writer.bytes_written)
}

fn pane_surface_variant_tag_len() -> usize {
    static TAG_LEN: std::sync::OnceLock<usize> = std::sync::OnceLock::new();
    *TAG_LEN.get_or_init(|| {
        let empty = PaneSurfaceFrame {
            boot_id: String::new(),
            projection_revision: 0,
            surface_revision: 0,
            frame: super::FrameData {
                cells: Vec::new(),
                width: 0,
                height: 0,
                cursor: None,
                hyperlinks: Vec::new(),
                graphics: Vec::new(),
            },
            panes: Vec::new(),
            splits: Vec::new(),
            popup: None,
            graphics: Default::default(),
        };
        let bare = encoded_size(&empty).unwrap_or(0);
        let with_variant = encoded_size(&ServerMessage::PaneSurface(empty)).unwrap_or(1);
        with_variant.saturating_sub(bare)
    })
}

pub(crate) fn message(
    last: &PaneSurfaceFrame,
    full: &mut ServerMessage,
) -> Result<Option<ServerMessage>, String> {
    let ServerMessage::PaneSurface(surface) = &*full else {
        return Ok(None);
    };
    let expected_cells = usize::from(surface.frame.width) * usize::from(surface.frame.height);
    if last.boot_id != surface.boot_id
        || last.frame.width != surface.frame.width
        || last.frame.height != surface.frame.height
        || last.frame.cells.len() != expected_cells
        || !decode::metadata_fits(surface)
    {
        return Ok(None);
    }
    let max = if surface.graphics.assets.is_empty()
        && surface.graphics.placements.is_empty()
        && surface.graphics.retained_assets.is_empty()
    {
        super::MAX_FRAME_SIZE
    } else {
        super::MAX_GRAPHICS_FRAME_SIZE
    };
    let ServerMessage::PaneSurface(surface) = full else {
        return Ok(None);
    };
    let cells = std::mem::take(&mut surface.frame.cells);
    let popup_grid = surface
        .popup
        .as_mut()
        .map(|popup| std::mem::take(&mut popup.frame.cells));
    let min_full_size = cells
        .len()
        .saturating_add(popup_grid.as_ref().map_or(0, Vec::len))
        .saturating_mul(6);
    let mut cached_full_size: Option<usize> = None;
    let mut compute_full_size = || -> Result<usize, String> {
        let empty_surface_size = pane_surface_variant_tag_len() + encoded_size(&*surface)?;
        let main_cells_delta = bincode_cells_vec_len(&cells) - 1;
        let popup_cells_delta = popup_grid
            .as_ref()
            .map_or(0, |grid| bincode_cells_vec_len(grid) - 1);
        Ok(empty_surface_size + main_cells_delta + popup_cells_delta)
    };
    let encoded: Result<Option<Vec<u8>>, String> = (|| {
        let Some(rows) = changed_rows_lazy(
            &last.frame.cells,
            &cells,
            surface.frame.width,
            max,
            &mut cached_full_size,
            &mut compute_full_size,
        )?
        else {
            return Ok(None);
        };
        let popup_cells = if let (Some(popup), Some(grid)) = (&surface.popup, &popup_grid) {
            if let Some(previous) = last.popup.as_ref().filter(|previous| {
                previous.terminal_id == popup.terminal_id
                    && previous.frame.width == popup.frame.width
                    && previous.frame.height == popup.frame.height
                    && previous.frame.cells.len() == grid.len()
            }) {
                let Some(rows) = changed_rows_lazy(
                    &previous.frame.cells,
                    grid,
                    popup.frame.width,
                    max,
                    &mut cached_full_size,
                    &mut compute_full_size,
                )?
                else {
                    return Ok(None);
                };
                Some(GridUpdateRef::Patch(rows))
            } else {
                Some(GridUpdateRef::Replace(grid))
            }
        } else {
            None
        };
        let delta = SurfaceDelta {
            base_projection_revision: last.projection_revision,
            base_surface_revision: last.surface_revision,
            surface: &*surface,
            rows,
            popup_cells,
        };
        if !delta.surface.graphics.assets.is_empty() {
            let delta_raw_size = encoded_size(&delta)?;
            let encoded_len =
                base64::encoded_len(delta_raw_size, false).ok_or("surface delta size overflow")?;
            let message_size = delta_control_encoded_len(encoded_len);
            if encoded_len > max || message_size > max {
                return Ok(None);
            }
            let full_size = match cached_full_size {
                Some(v) => v,
                None => {
                    let v = compute_full_size()?;
                    cached_full_size = Some(v);
                    v
                }
            };
            if encoded_len >= full_size || message_size >= full_size {
                return Ok(None);
            }
        }
        let bytes = bincode::serde::encode_to_vec(&delta, bincode::config::standard())
            .map_err(|error| error.to_string())?;
        let encoded_len =
            base64::encoded_len(bytes.len(), false).ok_or("surface delta size overflow")?;
        let message_size = delta_control_encoded_len(encoded_len);
        if encoded_len > max || message_size > max {
            return Ok(None);
        }
        if message_size >= min_full_size {
            let full_size = match cached_full_size {
                Some(v) => v,
                None => {
                    let v = compute_full_size()?;
                    cached_full_size = Some(v);
                    v
                }
            };
            if encoded_len >= full_size || message_size >= full_size {
                return Ok(None);
            }
        }
        Ok(Some(bytes))
    })();
    surface.frame.cells = cells;
    if let (Some(popup), Some(cells)) = (surface.popup.as_mut(), popup_grid) {
        popup.frame.cells = cells;
    }
    let Some(bytes) = encoded? else {
        return Ok(None);
    };
    Ok(Some(ServerMessage::EndpointControl {
        kind: MESSAGE_KIND.into(),
        data: STANDARD_NO_PAD.encode(bytes),
    }))
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::protocol::{ClientShellPopupSurface, FrameData};
    use ratatui::{buffer::Buffer, layout::Rect};

    fn surface() -> PaneSurfaceFrame {
        PaneSurfaceFrame {
            boot_id: "boot".into(),
            projection_revision: 1,
            surface_revision: 1,
            frame: FrameData::from_ratatui_buffer(&Buffer::empty(Rect::new(0, 0, 120, 40)), None),
            panes: Vec::new(),
            splits: Vec::new(),
            popup: None,
            graphics: Default::default(),
        }
    }

    fn framed_len(message: &ServerMessage) -> usize {
        let mut bytes = Vec::new();
        crate::protocol::write_message(&mut bytes, message).unwrap();
        bytes.len()
    }

    fn reconstruct(last: &PaneSurfaceFrame, next: &PaneSurfaceFrame) -> ServerMessage {
        let mut decoder = crate::protocol::surface_reuse::Decoder::new(true, false);
        decoder
            .decode(ServerMessage::PaneSurface(last.clone()))
            .unwrap();
        let update = message(last, &mut ServerMessage::PaneSurface(next.clone()))
            .unwrap()
            .expect("smaller delta");
        let mut bytes = Vec::new();
        crate::protocol::write_message(&mut bytes, &update).unwrap();
        let wire = crate::protocol::read_message(
            &mut bytes.as_slice(),
            crate::protocol::MAX_GRAPHICS_FRAME_SIZE,
        )
        .unwrap();
        let ServerMessage::PaneSurface(decoded) = decoder.decode(wire).unwrap() else {
            panic!("full surface");
        };
        assert_eq!(&decoded, next);
        update
    }

    #[test]
    fn surface_delta_keeps_a_cell_plus_projection_update_small() {
        let last = surface();
        let mut next = last.clone();
        next.surface_revision += 1;
        next.projection_revision += 1;
        next.frame.cells[0].symbol = "x".into();
        reconstruct(&last, &next);
        let expected = next.clone();
        let mut full = ServerMessage::PaneSurface(next);
        let update = message(&last, &mut full).unwrap().expect("sparse delta");
        assert!(framed_len(&update) < 1000);
        let ServerMessage::PaneSurface(next) = full else {
            panic!("full fallback");
        };
        assert_eq!(next, expected, "encoding must not consume the target grid");
    }

    #[test]
    fn surface_delta_keeps_popup_typing_small() {
        let mut last = surface();
        last.popup = Some(Box::new(ClientShellPopupSurface {
            terminal_id: "popup".into(),
            title: "popup".into(),
            width: None,
            height: None,
            frame: FrameData::from_ratatui_buffer(&Buffer::empty(Rect::new(0, 0, 100, 30)), None),
            mouse_reporting: false,
            sgr_pixel_mouse: false,
            pixel_width: 0,
            pixel_height: 0,
        }));
        let mut next = last.clone();
        next.surface_revision += 1;
        next.popup.as_mut().unwrap().frame.cells[0].symbol = "x".into();
        let update = reconstruct(&last, &next);
        assert!(framed_len(&update) < 1000);
        let mut replaced = next.clone();
        replaced.surface_revision += 1;
        replaced.popup.as_mut().unwrap().terminal_id = "replacement".into();
        reconstruct(&next, &replaced);
        let mut closed = replaced.clone();
        closed.surface_revision += 1;
        closed.popup = None;
        reconstruct(&replaced, &closed);
        let mut opened = closed.clone();
        opened.surface_revision += 1;
        opened.popup = last.popup;
        reconstruct(&closed, &opened);
    }

    #[test]
    fn surface_delta_reconstructs_cursor_hyperlinks_and_new_assets() {
        use crate::protocol::{
            CursorState, SurfaceGraphicsAsset, SurfaceGraphicsAssetKey, SurfaceGraphicsFormat,
            SurfaceGraphicsSource,
        };
        let last = surface();
        let mut next = last.clone();
        next.surface_revision += 1;
        next.projection_revision += 1;
        next.frame.cursor = Some(CursorState {
            x: 3,
            y: 2,
            visible: true,
            shape: 1,
        });
        next.frame.hyperlinks = vec!["https://example.com/\"quoted\"".into()];
        next.frame.cells[0].hyperlink = Some(0);
        next.graphics.assets.push(SurfaceGraphicsAsset {
            key: SurfaceGraphicsAssetKey {
                source: SurfaceGraphicsSource::PaneLayer {
                    pane_id: "w1:p1".into(),
                    layer_id: "image".into(),
                },
                image_width: 1,
                image_height: 1,
                format: SurfaceGraphicsFormat::Rgba,
                data_len: 4,
                data_fingerprint: 1,
            },
            data: vec![0, 128, 255, 255],
        });
        assert!(framed_len(&reconstruct(&last, &next)) < 1000);
        let mut changed = next.clone();
        changed.surface_revision += 1;
        changed.graphics.assets[0].data[0] = 255;
        changed.graphics.assets[0].key.data_fingerprint = 2;
        changed.frame.hyperlinks[0] = "https://other.example".into();
        reconstruct(&next, &changed);
    }

    #[test]
    fn surface_delta_uses_full_for_resize_and_when_full_is_smaller() {
        let last = surface();
        let mut next = last.clone();
        next.surface_revision += 1;
        for cell in &mut next.frame.cells {
            cell.symbol = "x".into();
        }
        assert!(
            message(&last, &mut ServerMessage::PaneSurface(next.clone()))
                .unwrap()
                .is_none()
        );
        next.frame.width += 1;
        assert!(message(&last, &mut ServerMessage::PaneSurface(next))
            .unwrap()
            .is_none());
    }

    #[test]
    fn surface_delta_rejects_wrong_baselines_and_invalid_metadata_without_advancing() {
        let last = surface();
        let mut next = last.clone();
        next.surface_revision += 1;
        next.frame.cells[0].symbol = "x".into();
        let update = reconstruct(&last, &next);
        let ServerMessage::EndpointControl { data, .. } = &update else {
            panic!("delta");
        };
        for case in 0..9 {
            let mut corrupt = decode(data).unwrap();
            match case {
                0 => corrupt.base_surface_revision += 1,
                1 => corrupt.base_projection_revision += 1,
                2 => corrupt.surface.surface_revision += 1,
                3 => corrupt.surface.boot_id = "different boot".into(),
                4 => corrupt.surface.frame.width += 1,
                5 => corrupt
                    .surface
                    .frame
                    .cells
                    .push(next.frame.cells[0].clone()),
                6 => corrupt.rows[0].cells[0].hyperlink = Some(0),
                7 => corrupt.rows.push(corrupt.rows[0].clone()),
                8 => corrupt.surface.projection_revision = 0,
                _ => unreachable!(),
            }
            let mut decoder = crate::protocol::surface_reuse::Decoder::new(true, false);
            decoder
                .decode(ServerMessage::PaneSurface(last.clone()))
                .unwrap();
            let bad = ServerMessage::EndpointControl {
                kind: MESSAGE_KIND.into(),
                data: STANDARD_NO_PAD.encode(
                    bincode::serde::encode_to_vec(&corrupt, bincode::config::standard()).unwrap(),
                ),
            };
            assert!(decoder.decode(bad).is_err(), "case {case}");
            let ServerMessage::PaneSurface(decoded) = decoder.decode(update.clone()).unwrap()
            else {
                panic!("full reconstruction");
            };
            assert_eq!(decoded, next);
        }
    }

    #[test]
    fn surface_delta_shares_baselines_with_legacy_patches_and_reuse() {
        let last = surface();
        let mut next = last.clone();
        next.surface_revision += 1;
        next.frame.cells[0].symbol = "a".into();
        let mut decoder = crate::protocol::surface_reuse::Decoder::new(true, false);
        decoder.decode(ServerMessage::PaneSurface(last)).unwrap();
        decoder
            .decode(ServerMessage::PaneSurfacePatch(
                crate::protocol::PaneSurfacePatch {
                    boot_id: next.boot_id.clone(),
                    projection_revision: next.projection_revision,
                    base_surface_revision: 1,
                    surface_revision: 2,
                    rows: vec![PaneSurfacePatchRow {
                        x: 0,
                        y: 0,
                        cells: vec![next.frame.cells[0].clone()],
                    }],
                    panes: Vec::new(),
                    cursor: None,
                },
            ))
            .unwrap();
        let base_revision = next.surface_revision;
        next.surface_revision += 1;
        next.projection_revision += 1;
        let reused = crate::protocol::surface_reuse::message(base_revision, &mut next)
            .unwrap()
            .unwrap();
        decoder.decode(reused).unwrap();
        let mut latest = next.clone();
        latest.surface_revision += 1;
        latest.projection_revision += 1;
        latest.frame.cells[1].symbol = "b".into();
        let update = message(&next, &mut ServerMessage::PaneSurface(latest.clone()))
            .unwrap()
            .unwrap();
        let ServerMessage::PaneSurface(decoded) = decoder.decode(update).unwrap() else {
            panic!("full reconstruction");
        };
        assert_eq!(decoded, latest);
    }

    #[test]
    fn surface_delta_checkerboard_borrows_cells_and_bounds_run_planning() {
        let last = surface();
        let mut next = last.clone();
        for (index, cell) in next.frame.cells.iter_mut().enumerate() {
            if index % 2 == 0 {
                cell.symbol = "x".into();
            }
        }
        let spans = changed_rows(&last.frame.cells, &next.frame.cells, 120, usize::MAX)
            .unwrap()
            .unwrap();
        assert_eq!(spans.len(), next.frame.cells.len() / 2);
        for span in spans {
            let start = usize::from(span.y) * 120 + usize::from(span.x);
            assert_eq!(span.cells.as_ptr(), next.frame.cells[start..].as_ptr());
        }
        assert!(changed_rows(&last.frame.cells, &next.frame.cells, 120, 1)
            .unwrap()
            .is_none());
        let mut large =
            FrameData::from_ratatui_buffer(&Buffer::empty(Rect::new(0, 0, 120, 100)), None);
        let baseline = large.cells.clone();
        for (index, cell) in large.cells.iter_mut().enumerate() {
            if index % 2 == 0 {
                cell.symbol = "x".into();
            }
        }
        assert!(changed_rows(&baseline, &large.cells, 120, usize::MAX)
            .unwrap()
            .is_none());
    }

    #[test]
    fn surface_delta_v1_binary_fixture_is_frozen() {
        use sha2::{Digest, Sha256};
        let last = surface();
        let mut next = last.clone();
        next.surface_revision += 1;
        next.projection_revision += 1;
        next.frame.cells[0].symbol = "x".into();
        let update = reconstruct(&last, &next);
        let mut bytes = Vec::new();
        crate::protocol::write_message(&mut bytes, &update).unwrap();
        assert_eq!(
            format!("{:x}", Sha256::digest(bytes)),
            "1effe2cbf998ff334bda9151995b87d54e646a1b90c10d853723d5bc1c8a84bf"
        );
    }

    #[test]
    fn surface_delta_rejects_invalid_spans_atomically_and_requires_negotiation() {
        let last = surface();
        let mut next = last.clone();
        next.surface_revision += 1;
        next.frame.cells[0].symbol = "x".into();
        let update = message(&last, &mut ServerMessage::PaneSurface(next.clone()))
            .unwrap()
            .unwrap();
        let mut legacy = crate::protocol::surface_reuse::Decoder::default();
        legacy
            .decode(ServerMessage::PaneSurface(last.clone()))
            .unwrap();
        assert!(legacy.decode(update.clone()).is_err());
        let mut decoder = crate::protocol::surface_reuse::Decoder::new(true, false);
        decoder.decode(ServerMessage::PaneSurface(last)).unwrap();
        let ServerMessage::EndpointControl { data, .. } = &update else {
            panic!("delta");
        };
        let mut corrupt = decode(data).unwrap();
        corrupt.rows.push(PaneSurfacePatchRow {
            x: 0,
            y: 40,
            cells: vec![next.frame.cells[0].clone()],
        });
        let bad = ServerMessage::EndpointControl {
            kind: MESSAGE_KIND.into(),
            data: STANDARD_NO_PAD.encode(
                bincode::serde::encode_to_vec(&corrupt, bincode::config::standard()).unwrap(),
            ),
        };
        assert!(decoder.decode(bad).is_err());
        let ServerMessage::PaneSurface(decoded) = decoder.decode(update.clone()).unwrap() else {
            panic!("recovered");
        };
        assert_eq!(decoded, next);
        assert!(
            decoder.decode(update.clone()).is_err(),
            "duplicate revision"
        );
        assert!(decode("not-base64!").is_err());
        let mut trailing = STANDARD_NO_PAD.decode(data).unwrap();
        trailing.push(0);
        assert!(decode(&STANDARD_NO_PAD.encode(trailing)).is_err());
    }
}
