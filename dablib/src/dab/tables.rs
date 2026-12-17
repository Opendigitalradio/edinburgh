use serde::{Serialize, Serializer};
use std::fmt;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
#[repr(u8)]
pub enum Language {
    Na = 0x00,
    Alb = 0x01,
    Bre = 0x02,
    Cat = 0x03,
    Hrv = 0x04,
    Cym = 0x05,
    Ces = 0x06,
    Dan = 0x07,
    Deu = 0x08,
    Eng = 0x09,
    Spa = 0x0A,
    Epo = 0x0B,
    Est = 0x0C,
    Eus = 0x0D,
    Fae = 0x0E,
    Fra = 0x0F,
    Fry = 0x10,
    Gle = 0x11,
    Glg = 0x13,
    Isl = 0x14,
    Ita = 0x15,
    Lat = 0x17,
    Lav = 0x18,
    Lux = 0x19,
    Lit = 0x1A,
    Hun = 0x1B,
    Mlt = 0x1C,
    Nld = 0x1D,
    Nor = 0x1E,
    Oci = 0x1F,
    Pol = 0x20,
    Por = 0x21,
    Ron = 0x22,
    Roh = 0x23,
    Srp = 0x24,
    Slk = 0x25,
    Slv = 0x26,
    Fin = 0x27,
    Swe = 0x28,
    Tur = 0x29,
    Zul = 0x45,
    Vie = 0x46,
    Uzb = 0x47,
    Urd = 0x48,
    Ukr = 0x49,
    Tha = 0x4A,
    Tel = 0x4B,
    Tat = 0x4C,
    Tam = 0x4D,
    Tgk = 0x4E,
    Swa = 0x4F,
    Som = 0x51,
    Sin = 0x52,
    Sho = 0x53,
    Rus = 0x56,
    Que = 0x57,
    Pst = 0x58,
    Pan = 0x59,
    Per = 0x5A,
    Ori = 0x5C,
    Nep = 0x5D,
    Mar = 0x5F,
    Mol = 0x60,
    Mal = 0x61,
    Mkd = 0x63,
    Kor = 0x65,
    Khm = 0x66,
    Kaz = 0x67,
    Jpn = 0x69,
    Ind = 0x6A,
    Hin = 0x6B,
    Heb = 0x6C,
    Gre = 0x70,
    Chi = 0x75,
    Bul = 0x77,
    Ben = 0x78,
    Arm = 0x7D,
    Ara = 0x7E,
    Amh = 0x7F,
    Unknown = 0xFF,
}

impl From<u8> for Language {
    fn from(value: u8) -> Self {
        match value {
            0x00 => Language::Na,
            0x01 => Language::Alb,
            0x02 => Language::Bre,
            0x03 => Language::Cat,
            0x04 => Language::Hrv,
            0x05 => Language::Cym,
            0x06 => Language::Ces,
            0x07 => Language::Dan,
            0x08 => Language::Deu,
            0x09 => Language::Eng,
            0x0A => Language::Spa,
            0x0B => Language::Epo,
            0x0C => Language::Est,
            0x0D => Language::Eus,
            0x0E => Language::Fae,
            0x0F => Language::Fra,
            0x10 => Language::Fry,
            0x11 => Language::Gle,
            0x13 => Language::Glg,
            0x14 => Language::Isl,
            0x15 => Language::Ita,
            0x17 => Language::Lat,
            0x18 => Language::Lav,
            0x19 => Language::Lux,
            0x1A => Language::Lit,
            0x1B => Language::Hun,
            0x1C => Language::Mlt,
            0x1D => Language::Nld,
            0x1E => Language::Nor,
            0x1F => Language::Oci,
            0x20 => Language::Pol,
            0x21 => Language::Por,
            0x22 => Language::Ron,
            0x23 => Language::Roh,
            0x24 => Language::Srp,
            0x25 => Language::Slk,
            0x26 => Language::Slv,
            0x27 => Language::Fin,
            0x28 => Language::Swe,
            0x29 => Language::Tur,
            0x45 => Language::Zul,
            0x46 => Language::Vie,
            0x47 => Language::Uzb,
            0x48 => Language::Urd,
            0x49 => Language::Ukr,
            0x4A => Language::Tha,
            0x4B => Language::Tel,
            0x4C => Language::Tat,
            0x4D => Language::Tam,
            0x4E => Language::Tgk,
            0x4F => Language::Swa,
            0x51 => Language::Som,
            0x52 => Language::Sin,
            0x53 => Language::Sho,
            0x56 => Language::Rus,
            0x57 => Language::Que,
            0x58 => Language::Pst,
            0x59 => Language::Pan,
            0x5A => Language::Per,
            0x5C => Language::Ori,
            0x5D => Language::Nep,
            0x5F => Language::Mar,
            0x60 => Language::Mol,
            0x61 => Language::Mal,
            0x63 => Language::Mkd,
            0x65 => Language::Kor,
            0x66 => Language::Khm,
            0x67 => Language::Kaz,
            0x69 => Language::Jpn,
            0x6A => Language::Ind,
            0x6B => Language::Hin,
            0x6C => Language::Heb,
            0x70 => Language::Gre,
            0x75 => Language::Chi,
            0x77 => Language::Bul,
            0x78 => Language::Ben,
            0x7D => Language::Arm,
            0x7E => Language::Ara,
            0x7F => Language::Amh,
            _ => Language::Unknown,
        }
    }
}

impl Serialize for Language {
    fn serialize<S>(&self, serializer: S) -> Result<S::Ok, S::Error>
    where
        S: Serializer,
    {
        serializer.serialize_str(&self.to_string())
    }
}

impl fmt::Display for Language {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Language::Na => write!(f, "Unknown/NA"),
            Language::Alb => write!(f, "Albanian"),
            Language::Amh => write!(f, "Amharic"),
            Language::Ara => write!(f, "Arabic"),
            Language::Arm => write!(f, "Armenian"),
            Language::Ben => write!(f, "Bengali"),
            Language::Bre => write!(f, "Breton"),
            Language::Bul => write!(f, "Bulgarian"),
            Language::Cat => write!(f, "Catalan"),
            Language::Ces => write!(f, "Czech"),
            Language::Chi => write!(f, "Chinese"),
            Language::Cym => write!(f, "Welsh"),
            Language::Dan => write!(f, "Danish"),
            Language::Deu => write!(f, "German"),
            Language::Eng => write!(f, "English"),
            Language::Epo => write!(f, "Esperanto"),
            Language::Est => write!(f, "Estonian"),
            Language::Eus => write!(f, "Basque"),
            Language::Fae => write!(f, "Faroese"),
            Language::Fin => write!(f, "Finnish"),
            Language::Fra => write!(f, "French"),
            Language::Fry => write!(f, "Frisian"),
            Language::Gle => write!(f, "Irish"),
            Language::Glg => write!(f, "Galician"),
            Language::Gre => write!(f, "Greek"),
            Language::Heb => write!(f, "Hebrew"),
            Language::Hin => write!(f, "Hindi"),
            Language::Hrv => write!(f, "Croatian"),
            Language::Hun => write!(f, "Hungarian"),
            Language::Ind => write!(f, "Indonesian"),
            Language::Isl => write!(f, "Icelandic"),
            Language::Ita => write!(f, "Italian"),
            Language::Jpn => write!(f, "Japanese"),
            Language::Kaz => write!(f, "Kazakh"),
            Language::Khm => write!(f, "Khmer"),
            Language::Kor => write!(f, "Korean"),
            Language::Lat => write!(f, "Latin"),
            Language::Lav => write!(f, "Latvian"),
            Language::Lit => write!(f, "Lithuanian"),
            Language::Lux => write!(f, "Luxembourgish"),
            Language::Mal => write!(f, "Malay"),
            Language::Mar => write!(f, "Marathi"),
            Language::Mkd => write!(f, "Macedonian"),
            Language::Mlt => write!(f, "Maltese"),
            Language::Mol => write!(f, "Moldavian"),
            Language::Nep => write!(f, "Nepali"),
            Language::Nld => write!(f, "Dutch"),
            Language::Nor => write!(f, "Norwegian"),
            Language::Oci => write!(f, "Occitan"),
            Language::Ori => write!(f, "Oriya"),
            Language::Pan => write!(f, "Punjabi"),
            Language::Per => write!(f, "Persian"),
            Language::Pol => write!(f, "Polish"),
            Language::Por => write!(f, "Portuguese"),
            Language::Pst => write!(f, "Pushtu"),
            Language::Que => write!(f, "Quechua"),
            Language::Ron => write!(f, "Romanian"),
            Language::Roh => write!(f, "Romansh"),
            Language::Rus => write!(f, "Russian"),
            Language::Sho => write!(f, "Shona"),
            Language::Sin => write!(f, "Sinhalese"),
            Language::Slk => write!(f, "Slovak"),
            Language::Slv => write!(f, "Slovene"),
            Language::Som => write!(f, "Somali"),
            Language::Spa => write!(f, "Spanish"),
            Language::Srp => write!(f, "Serbian"),
            Language::Swa => write!(f, "Swahili"),
            Language::Swe => write!(f, "Swedish"),
            Language::Tam => write!(f, "Tamil"),
            Language::Tat => write!(f, "Tatar"),
            Language::Tel => write!(f, "Telugu"),
            Language::Tgk => write!(f, "Tajik"),
            Language::Tha => write!(f, "Thai"),
            Language::Tur => write!(f, "Turkish"),
            Language::Ukr => write!(f, "Ukrainian"),
            Language::Urd => write!(f, "Urdu"),
            Language::Uzb => write!(f, "Uzbek"),
            Language::Vie => write!(f, "Vietnamese"),
            Language::Zul => write!(f, "Zulu"),
            Language::Unknown => write!(f, "UNKNOWN"),
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
#[repr(u16)]
pub enum UserApplication {
    Reserved = 0x000,
    Sls = 0x002,
    Tpeg = 0x004,
    Spi = 0x007,
    Dmb = 0x009,
    Filecasting = 0x00D,
    Fis = 0x00E,
    Journaline = 0x044A,

    Unknown(u8), // fallback for unmapped (0..=255 only)
}

impl From<u16> for UserApplication {
    fn from(value: u16) -> Self {
        match value {
            0x000 => UserApplication::Reserved,
            0x002 => UserApplication::Sls,
            0x004 => UserApplication::Tpeg,
            0x007 => UserApplication::Spi,
            0x009 => UserApplication::Dmb,
            0x00D => UserApplication::Filecasting,
            0x00E => UserApplication::Fis,
            0x044A => UserApplication::Journaline,
            val => UserApplication::Unknown((val & 0xFF) as u8),
        }
    }
}

impl fmt::Display for UserApplication {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            UserApplication::Reserved => write!(f, "Reserved"),
            UserApplication::Sls => write!(f, "SLS"),
            UserApplication::Tpeg => write!(f, "TPEG"),
            UserApplication::Spi => write!(f, "SPI"),
            UserApplication::Dmb => write!(f, "DMB"),
            UserApplication::Filecasting => write!(f, "Filecasting"),
            UserApplication::Fis => write!(f, "FIS"),
            UserApplication::Journaline => write!(f, "Journaline"),
            UserApplication::Unknown(v) => write!(f, "Unknown(0x{:02X})", v),
        }
    }
}

impl Serialize for UserApplication {
    fn serialize<S>(&self, serializer: S) -> Result<S::Ok, S::Error>
    where
        S: Serializer,
    {
        serializer.serialize_str(&self.to_string())
    }
}

// TS 101 756 table 12 (international table 1: all countries except North America)
const PROGRAMME_TYPES: [&str; 30] = [
    "No programme type",
    "News",
    "Current Affairs",
    "Information",
    "Sport",
    "Education",
    "Drama",
    "Culture",
    "Science",
    "Varied",
    "Pop Music",
    "Rock Music",
    "Easy Listening Music",
    "Light Classical",
    "Serious Classical",
    "Other Music",
    "Weather/meteorology",
    "Finance/Business",
    "Children's programmes",
    "Social Affairs",
    "Religion",
    "Phone In",
    "Travel",
    "Leisure",
    "Jazz Music",
    "Country Music",
    "National Music",
    "Oldies Music",
    "Folk Music",
    "Documentary",
];

/// name of a programme type code (FIG 0/17), None if the code is not in use
pub fn programme_type(code: u8) -> Option<&'static str> {
    PROGRAMME_TYPES.get(code as usize).copied()
}

// TS 101 756 table 14, by bit of the ASu / ASw flags (11 to 15 are reserved)
const ANNOUNCEMENT_TYPES: [&str; 11] = [
    "Alarm",
    "Road Traffic flash",
    "Transport flash",
    "Warning/Service",
    "News flash",
    "Area weather flash",
    "Event announcement",
    "Special event",
    "Programme Information",
    "Sport report",
    "Financial report",
];

/// names of the announcement types in ASu / ASw flags (FIG 0/18, 0/19), without reserved ones
pub fn announcement_types(flags: u16) -> Vec<&'static str> {
    let names = ANNOUNCEMENT_TYPES.iter().enumerate();
    names
        .filter(|(bit, _)| flags & (1 << bit) != 0)
        .map(|(_, name)| *name)
        .collect()
}

pub static EBU_LATIN_TO_UNICODE: [u16; 256] = [
    0x0000, 0x0118, 0x012E, 0x0172, 0x0102, 0x0116, 0x010E, 0x0218, 0x021A, 0x010A, 0x000A, 0x000B,
    0x0120, 0x0139, 0x017B, 0x0143, 0x0105, 0x0119, 0x012F, 0x0173, 0x0103, 0x0117, 0x010F, 0x0219,
    0x021B, 0x010B, 0x0147, 0x011A, 0x0121, 0x013A, 0x017C, 0x001F, 0x0020, 0x0021, 0x0022, 0x0023,
    0x0142, 0x0025, 0x0026, 0x0027, 0x0028, 0x0029, 0x002A, 0x002B, 0x002C, 0x002D, 0x002E, 0x002F,
    0x0030, 0x0031, 0x0032, 0x0033, 0x0034, 0x0035, 0x0036, 0x0037, 0x0038, 0x0039, 0x003A, 0x003B,
    0x003C, 0x003D, 0x003E, 0x003F, 0x0040, 0x0041, 0x0042, 0x0043, 0x0044, 0x0045, 0x0046, 0x0047,
    0x0048, 0x0049, 0x004A, 0x004B, 0x004C, 0x004D, 0x004E, 0x004F, 0x0050, 0x0051, 0x0052, 0x0053,
    0x0054, 0x0055, 0x0056, 0x0057, 0x0058, 0x0059, 0x005A, 0x005B, 0x016E, 0x005D, 0x0141, 0x005F,
    0x0104, 0x0061, 0x0062, 0x0063, 0x0064, 0x0065, 0x0066, 0x0067, 0x0068, 0x0069, 0x006A, 0x006B,
    0x006C, 0x006D, 0x006E, 0x006F, 0x0070, 0x0071, 0x0072, 0x0073, 0x0074, 0x0075, 0x0076, 0x0077,
    0x0078, 0x0079, 0x007A, 0x00AB, 0x016F, 0x00BB, 0x013D, 0x0126, 0x00E1, 0x00E0, 0x00E9, 0x00E8,
    0x00ED, 0x00EC, 0x00F3, 0x00F2, 0x00FA, 0x00F9, 0x00D1, 0x00C7, 0x015E, 0x00DF, 0x00A1, 0x0178,
    0x00E2, 0x00E4, 0x00EA, 0x00EB, 0x00EE, 0x00EF, 0x00F4, 0x00F6, 0x00FB, 0x00FC, 0x00F1, 0x00E7,
    0x015F, 0x011F, 0x0131, 0x00FF, 0x0136, 0x0145, 0x00A9, 0x0122, 0x011E, 0x011B, 0x0148, 0x0151,
    0x0150, 0x20AC, 0x00A3, 0x0024, 0x0100, 0x0112, 0x012A, 0x016A, 0x0137, 0x0146, 0x013B, 0x0123,
    0x013C, 0x0130, 0x0144, 0x0171, 0x0170, 0x00BF, 0x013E, 0x00B0, 0x0101, 0x0113, 0x012B, 0x016B,
    0x00C1, 0x00C0, 0x00C9, 0x00C8, 0x00CD, 0x00CC, 0x00D3, 0x00D2, 0x00DA, 0x00D9, 0x0158, 0x010C,
    0x0160, 0x017D, 0x00D0, 0x013F, 0x00C2, 0x00C4, 0x00CA, 0x00CB, 0x00CE, 0x00CF, 0x00D4, 0x00D6,
    0x00DB, 0x00DC, 0x0159, 0x010D, 0x0161, 0x017E, 0x0111, 0x0140, 0x00C3, 0x00C5, 0x00C6, 0x0152,
    0x0177, 0x00DD, 0x00D5, 0x00D8, 0x00DE, 0x014A, 0x0154, 0x0106, 0x015A, 0x0179, 0x0164, 0x00F0,
    0x00E3, 0x00E5, 0x00E6, 0x0153, 0x0175, 0x00FD, 0x00F5, 0x00F8, 0x00FE, 0x014B, 0x0155, 0x0107,
    0x015B, 0x017A, 0x0165, 0x0127,
];
