//! Verified static PNG/JPEG previews. Input is the completely verified ZIP
//! member, never a partial prefix. Only bounded native pixels leave this module;
//! no encoded image, embedded metadata, external file or URL is rendered.
use super::*;
use std::io::Cursor;
use zune_core::{bytestream::ZCursor, colorspace::ColorSpace, options::DecoderOptions};

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
enum Format {
    Png,
    Jpeg,
}

fn format_for(name: &[u8]) -> Option<Format> {
    let ext = name.rsplit(|b| *b == b'.').next()?;
    if ext.eq_ignore_ascii_case(b"png") && name.len() > ext.len() {
        Some(Format::Png)
    } else if (ext.eq_ignore_ascii_case(b"jpg") || ext.eq_ignore_ascii_case(b"jpeg"))
        && name.len() > ext.len()
    {
        Some(Format::Jpeg)
    } else {
        None
    }
}

pub(super) fn supported_name(name: &[u8]) -> bool {
    format_for(name).is_some()
}

fn preview_error(message: impl Into<String>) -> UiError {
    UiError::new(ErrorKind::Unsupported, message)
}

fn pixel_bytes(width: u32, height: u32) -> Result<usize, UiError> {
    let pixels = u64::from(width) * u64::from(height);
    if width == 0
        || height == 0
        || width > IMAGE_DIMENSION_LIMIT
        || height > IMAGE_DIMENSION_LIMIT
        || pixels > IMAGE_PIXEL_LIMIT
    {
        return Err(preview_error("Image dimensions exceed the preview budget"));
    }
    let size = usize::try_from(pixels * 4).map_err(ioerr)?;
    if size > IMAGE_RGBA_LIMIT {
        return Err(preview_error("Image pixels exceed the preview byte budget"));
    }
    Ok(size)
}

fn zeroed(size: usize) -> Result<Vec<u8>, UiError> {
    if size > IMAGE_RGBA_LIMIT {
        return Err(preview_error("Image allocation exceeds preview budget"));
    }
    let mut bytes = Vec::new();
    bytes.try_reserve_exact(size).map_err(ioerr)?;
    bytes.resize(size, 0);
    Ok(bytes)
}

fn png_pixels(bytes: &[u8], control: &OperationControl) -> Result<(u32, u32, Vec<u8>), UiError> {
    const PNG_SIGNATURE: &[u8] = b"\x89PNG\r\n\x1a\n";
    const PNG_END: &[u8] = b"\0\0\0\0IEND\xae\x42\x60\x82";
    if !bytes.starts_with(PNG_SIGNATURE) || !bytes.ends_with(PNG_END) {
        return Err(preview_error("Incomplete or unsupported PNG image"));
    }
    let mut decoder = png::Decoder::new_with_limits(
        Cursor::new(bytes),
        png::Limits {
            bytes: 32 * 1024 * 1024,
        },
    );
    // The preview never requests or returns ancillary text/ICC content.
    decoder.set_ignore_text_chunk(true);
    decoder.set_ignore_iccp_chunk(true);
    decoder.set_transformations(png::Transformations::EXPAND | png::Transformations::STRIP_16);
    let header = decoder.read_header_info().map_err(ioerr)?;
    let (width, height) = (header.width, header.height);
    let rgba_size = pixel_bytes(width, height)?;
    control.checkpoint()?;
    let mut reader = decoder.read_info().map_err(ioerr)?;
    if reader.info().animation_control().is_some() {
        return Err(preview_error("Animated PNG previews are not supported"));
    }
    let size = reader
        .output_buffer_size()
        .ok_or_else(|| preview_error("Image output size overflow"))?;
    if size == 0 || size > rgba_size || size > IMAGE_RGBA_LIMIT {
        return Err(preview_error(
            "PNG decoded output exceeds the preview budget",
        ));
    }
    let mut raw = zeroed(size)?;
    let info = reader.next_frame(&mut raw).map_err(ioerr)?;
    if info.width != width
        || info.height != height
        || info.bit_depth != png::BitDepth::Eight
        || info.buffer_size() != size
        || reader.info().animation_control().is_some()
    {
        return Err(preview_error("Unsupported PNG frame"));
    }
    reader.finish().map_err(ioerr)?;
    control.checkpoint()?;
    if info.color_type == png::ColorType::Rgba && raw.len() == rgba_size {
        return Ok((width, height, raw));
    }
    let channels = info.color_type.samples();
    if size != rgba_size / 4 * channels {
        return Err(preview_error("PNG pixel count mismatch"));
    }
    let mut rgba = zeroed(rgba_size)?;
    for (i, (src, dst)) in raw
        .chunks_exact(channels)
        .zip(rgba.chunks_exact_mut(4))
        .enumerate()
    {
        if i % 4096 == 0 {
            control.checkpoint()?;
        }
        match info.color_type {
            png::ColorType::Grayscale => dst.copy_from_slice(&[src[0], src[0], src[0], 255]),
            png::ColorType::GrayscaleAlpha => {
                dst.copy_from_slice(&[src[0], src[0], src[0], src[1]])
            }
            png::ColorType::Rgb => dst.copy_from_slice(&[src[0], src[1], src[2], 255]),
            _ => return Err(preview_error("Unsupported PNG color format")),
        }
    }
    Ok((width, height, rgba))
}

fn jpeg_pixels(bytes: &[u8], control: &OperationControl) -> Result<(u32, u32, Vec<u8>), UiError> {
    // Conservative static preview: a complete standalone JPEG ending at EOI.
    // Strict decoder options are installed before reading dimensions.
    if !bytes.starts_with(&[0xff, 0xd8]) || !bytes.ends_with(&[0xff, 0xd9]) {
        return Err(preview_error("Incomplete or unsupported JPEG image"));
    }
    let options = DecoderOptions::default()
        .set_strict_mode(true)
        .set_max_width(IMAGE_DIMENSION_LIMIT as usize)
        .set_max_height(IMAGE_DIMENSION_LIMIT as usize)
        .jpeg_set_out_colorspace(ColorSpace::RGBA);
    let mut decoder = zune_jpeg::JpegDecoder::new_with_options(ZCursor::new(bytes), options);
    decoder.decode_headers().map_err(ioerr)?;
    let (w, h) = decoder
        .dimensions()
        .ok_or_else(|| preview_error("JPEG dimensions unavailable"))?;
    let width = u32::try_from(w).map_err(ioerr)?;
    let height = u32::try_from(h).map_err(ioerr)?;
    let size = pixel_bytes(width, height)?;
    if decoder.output_buffer_size() != Some(size) {
        return Err(preview_error(
            "JPEG output size does not match the bounded RGBA frame",
        ));
    }
    control.checkpoint()?;
    let mut rgba = zeroed(size)?;
    decoder.decode_into(&mut rgba).map_err(ioerr)?;
    control.checkpoint()?;
    if decoder.dimensions() != Some((w, h)) || decoder.output_buffer_size() != Some(size) {
        return Err(preview_error("JPEG dimensions changed during decoding"));
    }
    Ok((width, height, rgba))
}

pub(super) fn decode(
    session: SessionId,
    entry: EntryId,
    name: &[u8],
    bytes: &[u8],
    control: &OperationControl,
) -> Result<VerifiedImage, UiError> {
    control.checkpoint()?;
    if bytes.is_empty() || bytes.len() > IMAGE_INPUT_LIMIT {
        return Err(preview_error(
            "Complete image exceeds the preview byte budget",
        ));
    }
    let format = format_for(name)
        .ok_or_else(|| preview_error("Only static PNG and JPEG previews are supported"))?;
    let (width, height, pixels) =
        std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| match format {
            Format::Png => png_pixels(bytes, control),
            Format::Jpeg => jpeg_pixels(bytes, control),
        }))
        .map_err(|_| preview_error("Image decoder could not safely read this entry"))??;
    control.checkpoint()?;
    if pixels.len() != pixel_bytes(width, height)? {
        return Err(preview_error(
            "Image pixel count does not match its dimensions",
        ));
    }
    Ok(VerifiedImage {
        session,
        entry,
        width,
        height,
        source_bytes: bytes.len() as u64,
        pixels_rgba: Arc::from(pixels),
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn ordinary_png_pixels_are_the_real_decoded_pixels() {
        let mut bytes = Vec::new();
        {
            let mut encoder = png::Encoder::new(&mut bytes, 2, 1);
            encoder.set_color(png::ColorType::Rgba);
            encoder.set_depth(png::BitDepth::Eight);
            let mut writer = encoder.write_header().unwrap();
            writer
                .write_image_data(&[10, 20, 30, 255, 40, 50, 60, 128])
                .unwrap();
            writer.finish().unwrap();
        }
        let control = OperationControl::default();
        let image = decode(1, 2, b"ordinary.png", &bytes, &control).unwrap();
        assert_eq!((image.width, image.height), (2, 1));
        assert_eq!(
            image.pixels_rgba.as_ref(),
            &[10, 20, 30, 255, 40, 50, 60, 128]
        );
        assert_eq!(image.source_bytes, bytes.len() as u64);
        assert!(decode(1, 2, b"ordinary.jpg", &bytes, &control).is_err());
        control.cancel();
        assert!(decode(1, 2, b"ordinary.png", &bytes, &control).is_err());
    }

    #[test]
    fn strict_dimensions_and_input_limit_refuse_without_decode() {
        assert!(pixel_bytes(0, 1).is_err());
        assert!(pixel_bytes(2049, 1).is_err());
        assert_eq!(pixel_bytes(2048, 2048).unwrap(), IMAGE_RGBA_LIMIT);
        assert!(!supported_name(b"image.svg"));
        assert!(!supported_name(b"image.gif"));
        assert!(supported_name(b"image.JPG"));
        assert!(decode(
            1,
            1,
            b"large.png",
            &vec![0; IMAGE_INPUT_LIMIT + 1],
            &OperationControl::default()
        )
        .is_err());
    }
    #[test]
    fn ordinary_static_jpeg_is_decoded_with_strict_bounds() {
        // Locally generated solid RGB(120,80,40) 8x8 JPEG, no user content.
        let bytes = include_bytes!("../tests/fixtures/ordinary-preview.jpg");
        let image = decode(1, 2, b"ordinary.jpg", bytes, &OperationControl::default()).unwrap();
        assert_eq!((image.width, image.height), (8, 8));
        assert_eq!(image.pixels_rgba.len(), 8 * 8 * 4);
        for pixel in image.pixels_rgba.chunks_exact(4) {
            assert!((i16::from(pixel[0]) - 120).abs() < 8);
            assert!((i16::from(pixel[1]) - 80).abs() < 8);
            assert!((i16::from(pixel[2]) - 40).abs() < 8);
            assert_eq!(pixel[3], 255);
        }
    }
}
