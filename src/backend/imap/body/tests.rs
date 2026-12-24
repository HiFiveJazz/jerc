use super::*;
fn text(subtype: &'static str, size: u32) -> BodyStructure<'static> {
    use io_imap::types::{
        body::{BasicFields, Body},
        core::NString,
    };
    BodyStructure::Single {
        body: Body {
            basic: BasicFields {
                parameter_list: vec![],
                id: NString(None),
                description: NString(None),
                content_transfer_encoding: "7bit".try_into().unwrap(),
                size,
            },
            specific: SpecificFields::Text {
                subtype: subtype.try_into().unwrap(),
                number_of_lines: 1,
            },
        },
        extension_data: None,
    }
}

fn image() -> BodyStructure<'static> {
    use io_imap::types::{
        body::{BasicFields, Body},
        core::NString,
    };
    BodyStructure::Single {
        body: Body {
            basic: BasicFields {
                parameter_list: vec![(
                    "name".try_into().unwrap(),
                    "large.png".try_into().unwrap(),
                )],
                id: NString(Some("<image-id>".try_into().unwrap())),
                description: NString(None),
                content_transfer_encoding: "base64".try_into().unwrap(),
                size: 23_000_000,
            },
            specific: SpecificFields::Basic {
                r#type: "image".try_into().unwrap(),
                subtype: "png".try_into().unwrap(),
            },
        },
        extension_data: None,
    }
}

fn multipart(
    subtype: &'static str,
    children: Vec<BodyStructure<'static>>,
) -> BodyStructure<'static> {
    BodyStructure::Multi {
        bodies: children.try_into().unwrap(),
        subtype: subtype.try_into().unwrap(),
        extension_data: None,
    }
}

#[test]
fn large_related_image_selects_only_readable_sections() {
    let structure = multipart(
        "related",
        vec![
            multipart("alternative", vec![text("plain", 32), text("html", 112)]),
            image(),
        ],
    );
    let plan = plan(&structure).unwrap();
    let numbers = |part: &MimePart| part.path.iter().map(|n| n.get()).collect::<Vec<_>>();
    assert_eq!(numbers(plan.plain.as_ref().unwrap()), vec![1, 1]);
    assert_eq!(numbers(plan.html.as_ref().unwrap()), vec![1, 2]);
    assert_eq!(plan.attachments.len(), 1);
    assert_eq!(numbers(&plan.attachments[0]), vec![2]);
    assert_eq!(plan.attachments[0].name, "large.png");
    assert_eq!(plan.attachments[0].size, 23_000_000);
}

#[test]
fn unsupported_or_composite_mime_is_not_silently_flattened() {
    assert!(plan(&multipart("signed", vec![text("plain", 12), image()])).is_none());
    assert!(
        plan(&multipart(
            "mixed",
            vec![text("plain", 12), text("plain", 15)]
        ))
        .is_none()
    );
}

#[test]
fn base64_stream_handles_chunk_boundaries_and_wrapping() {
    let mut decoder = Base64Chunks::default();
    let mut output = Vec::new();
    for chunk in [b"aG".as_slice(), b"Vs\r\n", b"bG8", b"hIQ", b"==\r\n"] {
        decoder.write(chunk, &mut output).unwrap();
    }
    decoder.finish().unwrap();
    assert_eq!(output, b"hello!!");
}
#[test]
fn base64_stream_rejects_truncated_or_trailing_data() {
    let mut decoder = Base64Chunks::default();
    decoder.write(b"aG", &mut Vec::new()).unwrap();
    assert!(decoder.finish().is_err());
    let mut decoder = Base64Chunks::default();
    decoder.write(b"YQ==", &mut Vec::new()).unwrap();
    assert!(decoder.write(b"Yg==", &mut Vec::new()).is_err());
}
