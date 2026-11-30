#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum Expected {
    InvalidIdentifier,
    InvalidShape,
    MultipleEntries,
    Decode,
}

/// Shared typed-error oracle: MessagePack bytes and the public wire error variant.
pub(crate) const CASES: &[(&[u8], Expected)] = &[
    (&[0x81, 0x63, 0xc0], Expected::InvalidIdentifier), // unknown unsigned id
    (&[0x82, 0x00, 0xc0, 0x01, 0xc0], Expected::MultipleEntries),
    (&[0x80], Expected::InvalidShape),
    (&[0xc0], Expected::InvalidShape),
    (&[0xa1, b'x'], Expected::InvalidShape),
    (&[0xd0, 0x00], Expected::InvalidIdentifier), // signed marker carrying valid id 0
    (&[0x81, 0xa1, b'x', 0xc0], Expected::InvalidIdentifier),
    (&[0x81, 0x01, 0xa1, b'x'], Expected::Decode), // wrong payload type
    (&[0x00, 0xff], Expected::Decode),             // trailing bytes
    (&[0x01], Expected::InvalidShape),             // bare id of a payload variant
    (&[0x63], Expected::InvalidIdentifier),        // bare unknown id
    (&[0x90], Expected::InvalidShape),             // top-level array
    (&[0x81, 0xd0, 0x00, 0xc0], Expected::InvalidIdentifier), // signed map key
];

/// Contract subset that holds for every enum shape (named-with toys included).
pub(crate) const IDENTIFIER_CASES: &[(&[u8], Expected)] = &[
    (&[0x81, 0x63, 0xc0], Expected::InvalidIdentifier),
    (&[0xd0, 0x00], Expected::InvalidIdentifier),
    (&[0x81, 0xa1, b'x', 0xc0], Expected::InvalidIdentifier),
    (&[0x81, 0xd0, 0x00, 0xc0], Expected::InvalidIdentifier),
    (&[0x82, 0x00, 0xc0, 0x01, 0xc0], Expected::MultipleEntries),
];

pub(crate) fn assert_cases<T>(name: &str)
where
    T: serde::de::DeserializeOwned + std::fmt::Debug,
{
    for &(bytes, expected) in IDENTIFIER_CASES {
        let error = crate::wire::codec::wire_decode::<T>(bytes)
            .expect_err("identifier contract input must be rejected");
        assert!(matches(&error, expected), "{name}: {error:?}");
    }
}

pub(crate) fn matches<E>(
    error: &crate::wire::codec::StrictIdsError<E>,
    expected: Expected,
) -> bool {
    use crate::wire::codec::StrictIdsError;
    matches!(
        (error, expected),
        (
            StrictIdsError::InvalidIdentifier,
            Expected::InvalidIdentifier
        ) | (StrictIdsError::InvalidShape, Expected::InvalidShape)
            | (StrictIdsError::MultipleEntries, Expected::MultipleEntries)
            | (StrictIdsError::Decode(_), Expected::Decode)
    )
}
