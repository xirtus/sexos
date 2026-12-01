//! AVIF pictures: recognised by their `ftyp` brand and handed to the program's decoder.

const STILL: &[u8] = include_bytes!("../../../scripts/web_site/still.avif");

#[test]
fn avif_is_recognised_by_its_brand() {
    assert!(sex_web::is_avif(STILL));
    // An MP4 video is not a picture.
    let mp4 = b"\0\0\0\x18ftypisom\0\0\x02\0isomiso2";
    assert!(!sex_web::is_avif(mp4));
    // A compatible brand is enough.
    let compatible = b"\0\0\0\x18ftypmif1\0\0\0\0mif1avif";
    assert!(sex_web::is_avif(compatible));
    assert!(!sex_web::is_avif(b"\x89PNG\r\n\x1a\n"));
}

fn solid(_: &[u8], w: usize, h: usize) -> Option<sex_web::Image> {
    let (w, h) = (w.min(96), h.min(48));
    Some(sex_web::Image { width: w, height: h, pixels: vec![0xFFE0_7020; w * h] })
}

#[test]
fn avif_goes_to_the_decoder_the_program_set() {
    sex_web::set_avif_decoder(solid);
    let img = sex_web::decode_image(STILL, 50, 50).unwrap();
    assert_eq!((img.width, img.height), (50, 48));
    assert_eq!(img.pixels[0], 0xFFE0_7020);
}


#[test]
fn inline_raster_images_check_the_declared_format_and_size() {
    let png = "data:image/png;base64,%69VBORw0KGgoAAAANSUhEUgAAAAEAAAABCAYAAAAfFcSJAAAADUlEQVR4nGNg/M/wHwAEBQIALSECewAAAABJRU5ErkJggg==";
    let bytes = sex_web::data_image_bytes(png).unwrap();
    assert_eq!(sex_image::dimensions(&bytes).unwrap(), (sex_image::Format::Png, 1, 1));
    assert!(sex_web::data_image_bytes(&png.replace("image/png", "image/jpeg")).is_none());
    assert!(sex_web::data_image_bytes("data:text/html;base64,PGh0bWw+").is_none());
    assert!(sex_web::data_image_bytes("data:image/png;base64,%zz").is_none());
    assert_eq!(sex_web::data_image_bytes("data:image/gif,GIF89a%00%00#ignored").unwrap(), b"GIF89a\0\0");
    assert!(sex_web::data_image_bytes(&format!("data:image/png;base64,{}", "A".repeat((6 << 20) + 1))).is_none());
}
