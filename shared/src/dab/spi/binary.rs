// SPI binary encoding - tag / length / value object tree (ETSI TS 102 371 clause 5)

use thiserror::Error;

pub const TAG_CDATA: u8 = 0x01;
pub const TAG_EPG: u8 = 0x02;
pub const TAG_SERVICE_INFORMATION: u8 = 0x03;
pub const TAG_TOKEN_TABLE: u8 = 0x04;
pub const TAG_DEFAULT_LANGUAGE: u8 = 0x06;

const MAX_DEPTH: usize = 32;

#[derive(Debug, Error, PartialEq)]
pub enum BinaryError {
    #[error("unexpected end of data")]
    Truncated,
    #[error("unknown top-level element 0x{0:02X}")]
    UnknownTopLevel(u8),
    #[error("nesting too deep")]
    TooDeep,
}

#[derive(Debug, Clone, PartialEq)]
pub struct Attribute {
    pub tag: u8,
    pub data: Vec<u8>,
}

#[derive(Debug, Clone, PartialEq)]
pub struct Element {
    pub tag: u8,
    pub attributes: Vec<Attribute>,
    pub children: Vec<Element>,
    // CDATA with string tokens resolved
    pub cdata: Option<String>,
}

impl Element {
    pub fn attr(&self, tag: u8) -> Option<&[u8]> {
        self.attributes
            .iter()
            .find(|a| a.tag == tag)
            .map(|a| a.data.as_slice())
    }

    pub fn children(&self, tag: u8) -> impl Iterator<Item = &Element> {
        self.children.iter().filter(move |c| c.tag == tag)
    }

    pub fn child(&self, tag: u8) -> Option<&Element> {
        self.children(tag).next()
    }
}

#[derive(Debug, Clone, PartialEq)]
pub struct Document {
    pub root: Element,
    pub tokens: Vec<(u8, Vec<u8>)>,
    pub default_language: Option<String>,
}

impl Document {
    pub fn decode(data: &[u8]) -> Result<Self, BinaryError> {
        let (tag, value, _) = read_tlv(data)?;

        if tag != TAG_EPG && tag != TAG_SERVICE_INFORMATION {
            return Err(BinaryError::UnknownTopLevel(tag));
        }

        // the string token table and default language come before any child element
        let mut tokens = Vec::new();
        let mut default_language = None;
        let mut offset = 0;
        while offset < value.len() {
            let (t, v, n) = read_tlv(&value[offset..])?;
            match t {
                TAG_TOKEN_TABLE => tokens = read_tokens(v)?,
                TAG_DEFAULT_LANGUAGE => {
                    default_language = Some(String::from_utf8_lossy(v).to_string())
                }
                _ => {}
            }
            offset += n;
        }

        let root = read_element(tag, value, &tokens, 0)?;

        Ok(Self {
            root,
            tokens,
            default_language,
        })
    }

    // decode a string attribute, resolving string tokens
    pub fn string(&self, data: &[u8]) -> String {
        resolve_tokens(data, &self.tokens)
    }
}

// returns (tag, value, total length)
fn read_tlv(data: &[u8]) -> Result<(u8, &[u8], usize), BinaryError> {
    if data.len() < 2 {
        return Err(BinaryError::Truncated);
    }
    let tag = data[0];
    let (len, header) = match data[1] {
        0xFE => {
            let b = data.get(2..4).ok_or(BinaryError::Truncated)?;
            (u16::from_be_bytes([b[0], b[1]]) as usize, 4)
        }
        0xFF => {
            let b = data.get(2..5).ok_or(BinaryError::Truncated)?;
            (u32::from_be_bytes([0, b[0], b[1], b[2]]) as usize, 5)
        }
        len => (len as usize, 2),
    };
    let value = data
        .get(header..header + len)
        .ok_or(BinaryError::Truncated)?;
    Ok((tag, value, header + len))
}

fn read_tokens(data: &[u8]) -> Result<Vec<(u8, Vec<u8>)>, BinaryError> {
    // tokens use a plain 8-bit length (TS 102 371 table 6)
    let mut tokens = Vec::new();
    let mut offset = 0;
    while offset + 2 <= data.len() {
        let tag = data[offset];
        let len = data[offset + 1] as usize;
        let value = data
            .get(offset + 2..offset + 2 + len)
            .ok_or(BinaryError::Truncated)?;
        tokens.push((tag, value.to_vec()));
        offset += 2 + len;
    }
    Ok(tokens)
}

fn resolve_tokens(data: &[u8], tokens: &[(u8, Vec<u8>)]) -> String {
    if tokens.is_empty() {
        return String::from_utf8_lossy(data).to_string();
    }
    let mut out = Vec::with_capacity(data.len());
    for &b in data {
        match tokens.iter().find(|(t, _)| *t == b) {
            Some((_, s)) => out.extend_from_slice(s),
            None => out.push(b),
        }
    }
    String::from_utf8_lossy(&out).to_string()
}

fn read_element(
    tag: u8,
    value: &[u8],
    tokens: &[(u8, Vec<u8>)],
    depth: usize,
) -> Result<Element, BinaryError> {
    if depth > MAX_DEPTH {
        return Err(BinaryError::TooDeep);
    }

    let top_level = depth == 0;
    let mut element = Element {
        tag,
        attributes: Vec::new(),
        children: Vec::new(),
        cdata: None,
    };

    let mut offset = 0;
    while offset < value.len() {
        let (t, v, n) = read_tlv(&value[offset..])?;
        offset += n;

        match t {
            TAG_CDATA => element.cdata = Some(resolve_tokens(v, tokens)),
            TAG_TOKEN_TABLE | TAG_DEFAULT_LANGUAGE if top_level => {}
            0x80.. => element.attributes.push(Attribute {
                tag: t,
                data: v.to_vec(),
            }),
            _ => element
                .children
                .push(read_element(t, v, tokens, depth + 1)?),
        }
    }

    Ok(element)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn decodes_nested_elements_attributes_and_cdata() {
        // <serviceInformation><ensemble id=e1.c185><shortName>"Lon"</shortName></ensemble>
        let data = [
            0x03, 0x0E, 0x26, 0x0C, 0x80, 0x03, 0xE1, 0xC1, 0x85, 0x10, 0x05, 0x01, 0x03, b'L',
            b'o', b'n',
        ];
        let doc = Document::decode(&data).unwrap();
        let ensemble = doc.root.child(0x26).unwrap();
        assert_eq!(ensemble.attr(0x80), Some(&[0xE1, 0xC1, 0x85][..]));
        assert_eq!(ensemble.child(0x10).unwrap().cdata.as_deref(), Some("Lon"));
    }

    #[test]
    fn resolves_string_tokens_and_default_language() {
        // token 0x01 = "Radio ", default language "de", <shortName>"\x01X"</shortName>
        let data = [
            0x03, 0x14, 0x04, 0x08, 0x01, 0x06, b'R', b'a', b'd', b'i', b'o', b' ', 0x06, 0x02,
            b'd', b'e', 0x10, 0x04, 0x01, 0x02, 0x01, b'X',
        ];
        let doc = Document::decode(&data).unwrap();
        assert_eq!(doc.default_language.as_deref(), Some("de"));
        assert_eq!(doc.root.children.len(), 1);
        assert_eq!(
            doc.root.child(0x10).unwrap().cdata.as_deref(),
            Some("Radio X")
        );
    }

    #[test]
    fn decodes_extended_lengths() {
        // root: 16-bit length 259, shortName: 16-bit length 255, CDATA: 253
        let mut data = vec![0x03, 0xFE, 0x01, 0x03, 0x10, 0xFE, 0x00, 0xFF, 0x01, 0xFD];
        data.extend(vec![b'a'; 0xFD]);
        let doc = Document::decode(&data).unwrap();
        assert_eq!(
            doc.root.child(0x10).unwrap().cdata.as_ref().unwrap().len(),
            0xFD
        );
    }

    #[test]
    fn rejects_truncated_and_unknown_objects() {
        assert_eq!(
            Document::decode(&[0x03, 0x05, 0x10]),
            Err(BinaryError::Truncated)
        );
        assert_eq!(
            Document::decode(&[0x07, 0x00]),
            Err(BinaryError::UnknownTopLevel(0x07))
        );
    }
}
