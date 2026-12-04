//! Test fixtures shared by unit and integration tests.

/// Smallest JPEG-shaped byte stream carrying an EXIF DateTimeOriginal ("YYYY:MM:DD HH:MM:SS").
pub fn jpeg_with_exif_date(date: &str) -> Vec<u8> {
    assert_eq!(date.len(), 19);
    let mut tiff = Vec::new();
    tiff.extend_from_slice(b"II\x2a\x00");
    tiff.extend_from_slice(&8u32.to_le_bytes());
    // IFD0: one entry -> ExifIFDPointer
    tiff.extend_from_slice(&1u16.to_le_bytes());
    tiff.extend_from_slice(&0x8769u16.to_le_bytes());
    tiff.extend_from_slice(&4u16.to_le_bytes());
    tiff.extend_from_slice(&1u32.to_le_bytes());
    tiff.extend_from_slice(&26u32.to_le_bytes());
    tiff.extend_from_slice(&0u32.to_le_bytes());
    // Exif IFD: DateTimeOriginal
    tiff.extend_from_slice(&1u16.to_le_bytes());
    tiff.extend_from_slice(&0x9003u16.to_le_bytes());
    tiff.extend_from_slice(&2u16.to_le_bytes());
    tiff.extend_from_slice(&20u32.to_le_bytes());
    tiff.extend_from_slice(&44u32.to_le_bytes());
    tiff.extend_from_slice(&0u32.to_le_bytes());
    tiff.extend_from_slice(date.as_bytes());
    tiff.push(0);

    let mut app1 = b"Exif\0\0".to_vec();
    app1.extend(tiff);
    let mut out = vec![0xFF, 0xD8, 0xFF, 0xE1];
    out.extend_from_slice(&((app1.len() + 2) as u16).to_be_bytes());
    out.extend(app1);
    out.extend_from_slice(&[0xFF, 0xD9]);
    out
}

/// How the XMP in [`jpeg_with_motion`] describes the embedded video.
#[derive(Debug, Clone, Copy)]
pub enum XmpStyle {
    /// Google Container directory: Primary item first, then a `MotionPhoto` item with `Item:Length`.
    Container,
    /// Legacy `GCamera:MicroVideoOffset`.
    MicroVideo,
}

/// Minimal mp4 with an `ftyp`, a `mdat` and a `moov/mvhd` carrying `unix` as creation time.
pub fn mp4_with_creation(unix: i64) -> Vec<u8> {
    let mac = (unix + 2_082_844_800) as u32;
    let mut ftyp = vec![0, 0, 0, 16];
    ftyp.extend_from_slice(b"ftypisom\0\0\0\0");
    let mut mvhd = 28u32.to_be_bytes().to_vec();
    mvhd.extend_from_slice(b"mvhd\0\0\0\0");
    mvhd.extend_from_slice(&mac.to_be_bytes());
    mvhd.extend_from_slice(&[0; 12]);
    let mut moov = ((8 + mvhd.len()) as u32).to_be_bytes().to_vec();
    moov.extend_from_slice(b"moov");
    moov.extend(mvhd);
    let mut mdat = 400u32.to_be_bytes().to_vec();
    mdat.extend_from_slice(b"mdat");
    mdat.resize(400, 1);
    [ftyp, mdat, moov].concat()
}

/// JPEG with an APP1 XMP segment, padded to `still_len` bytes, followed by `video`.
pub fn jpeg_with_motion(still_len: usize, video: &[u8], xmp_style: XmpStyle) -> Vec<u8> {
    let xmp = match xmp_style {
        XmpStyle::Container => format!(
            "<x:xmpmeta xmlns:x=\"adobe:ns:meta/\"><rdf:RDF><rdf:Description \
             xmlns:Container=\"http://ns.google.com/photos/1.0/container/\" \
             xmlns:Item=\"http://ns.google.com/photos/1.0/container/item/\">\
             <Container:Directory><rdf:Seq>\
             <rdf:li><Container:Item Item:Mime=\"image/jpeg\" Item:Semantic=\"Primary\" Item:Length=\"0\"/></rdf:li>\
             <rdf:li><Container:Item Item:Mime=\"video/mp4\" Item:Semantic=\"MotionPhoto\" Item:Length=\"{}\"/></rdf:li>\
             </rdf:Seq></Container:Directory></rdf:Description></rdf:RDF></x:xmpmeta>",
            video.len()
        ),
        XmpStyle::MicroVideo => format!(
            "<x:xmpmeta xmlns:x=\"adobe:ns:meta/\"><rdf:RDF><rdf:Description \
             xmlns:GCamera=\"http://ns.google.com/photos/1.0/camera/\" \
             GCamera:MicroVideo=\"1\" GCamera:MicroVideoOffset=\"{}\"/></rdf:RDF></x:xmpmeta>",
            video.len()
        ),
    };
    let mut app1 = b"http://ns.adobe.com/xap/1.0/\0".to_vec();
    app1.extend_from_slice(xmp.as_bytes());
    let mut out = vec![0xFF, 0xD8, 0xFF, 0xE1];
    out.extend_from_slice(&((app1.len() + 2) as u16).to_be_bytes());
    out.extend(app1);
    assert!(out.len() + 2 <= still_len, "still_len too small for XMP");
    out.resize(still_len - 2, 0);
    out.extend_from_slice(&[0xFF, 0xD9]);
    out.extend_from_slice(video);
    out
}
