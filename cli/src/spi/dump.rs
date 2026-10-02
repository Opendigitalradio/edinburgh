// continuous dump of decoded SPI data into a directory
//
//   <dir>/status.json                                carousel progress
//   <dir>/si/<ecc>.<eid>.json                        service information
//   <dir>/pi/<bearer>_<start>.json                   programme information
//   <dir>/logos/<ecc>.<sid>/<kind>[_<w>x<h>].<ext>   service logos
//   <dir>/raw-objects/<content name>                 every carousel object, as received
//   <dir>/raw-objects/index.json                     TransportId, content type and detected
//                                                    content of the raw objects
//
// files are replaced atomically (write to a temporary file, then rename),
// so the directory can be read while it is being updated.

use std::collections::BTreeMap;
use std::fs;
use std::io;
use std::path::{Path, PathBuf};

use serde::Serialize;
use shared::dab::bus::DabEvent;
use shared::dab::spi::{
    SpiProgrammeInformation, SpiRawObject, SpiServiceInformation, SpiServiceLogo,
};

#[derive(Debug, Serialize)]
struct RawObjectEntry {
    transport_id: u16,
    content_name: Option<String>,
    content_type: String,
    size: usize,
    // content detected from the first bytes of the body
    detected: &'static str,
}

pub struct SpiDump {
    dir: PathBuf,
    // raw objects by file name
    raw_objects: BTreeMap<String, RawObjectEntry>,
}

// clap value parser: the directory has to exist
pub fn existing_dir(value: &str) -> Result<PathBuf, String> {
    let path = PathBuf::from(value);
    if path.is_dir() {
        Ok(path)
    } else {
        Err(format!("directory does not exist: {}", value))
    }
}

impl SpiDump {
    pub fn new(dir: PathBuf) -> Self {
        tracing::info!("SPI: dumping to {}", dir.display());
        Self {
            dir,
            raw_objects: BTreeMap::new(),
        }
    }

    pub fn handle(&mut self, event: &DabEvent) {
        let result = match event {
            DabEvent::SpiServiceInformationReceived(si) => self.write_si(si),
            DabEvent::SpiProgrammeInformationReceived(pi) => self.write_pi(pi),
            DabEvent::SpiServiceLogoReceived(logo) => self.write_logo(logo),
            DabEvent::SpiCarouselStatusUpdated(status) => {
                self.write_json(Path::new("status.json"), status)
            }
            DabEvent::SpiRawObjectReceived(object) => self.write_raw_object(object),
            _ => return,
        };

        if let Err(e) = result {
            tracing::warn!("SPI dump: {}", e);
        }
    }

    fn write_si(&self, si: &SpiServiceInformation) -> io::Result<()> {
        let name = si.scope_id.as_deref().unwrap_or("unknown");
        self.write_json(&Path::new("si").join(format!("{}.json", name)), si)
    }

    fn write_pi(&self, pi: &SpiProgrammeInformation) -> io::Result<()> {
        let service = pi
            .scope
            .as_ref()
            .map(|b| b.to_string().replace(':', "_"))
            .unwrap_or_else(|| "unknown".into());
        let start = pi
            .info
            .scope_start
            .map(|t| format_utc(t.utc))
            .unwrap_or_else(|| "unknown".into());
        self.write_json(
            &Path::new("pi").join(format!("{}_{}.json", service, start)),
            pi,
        )
    }

    fn write_logo(&self, logo: &SpiServiceLogo) -> io::Result<()> {
        let kind = logo
            .kind
            .map(|k| k.to_string())
            .unwrap_or_else(|| "unknown".into());
        let size = match (logo.width, logo.height) {
            (Some(w), Some(h)) => format!("_{}x{}", w, h),
            _ => String::new(),
        };
        let ext = match logo.mimetype.as_str() {
            "image/png" => "png",
            "image/jpeg" => "jpg",
            "image/gif" => "gif",
            _ => "bin",
        };

        let path = Path::new("logos")
            .join(format!("{:02x}.{:04x}", logo.ecc, logo.sid))
            .join(format!("{}{}.{}", kind, size, ext));
        self.write(&path, &logo.data)
    }

    fn write_raw_object(&mut self, object: &SpiRawObject) -> io::Result<()> {
        // ContentNames may look like paths - keep everything in one directory
        let name = object
            .content_name
            .as_deref()
            .map(|n| n.replace(['/', '\\'], "_"))
            .filter(|n| !n.is_empty() && !n.starts_with('.'))
            .unwrap_or_else(|| format!("tid_{}", object.transport_id));

        let raw = Path::new("raw-objects");
        self.write(&raw.join(&name), &object.body)?;

        self.raw_objects.insert(
            name,
            RawObjectEntry {
                transport_id: object.transport_id,
                content_name: object.content_name.clone(),
                content_type: object.content_type.clone(),
                size: object.body.len(),
                detected: object.detected(),
            },
        );
        self.write_json(&raw.join("index.json"), &self.raw_objects)
    }

    fn write_json<T: Serialize>(&self, path: &Path, value: &T) -> io::Result<()> {
        let data = serde_json::to_vec_pretty(value).map_err(io::Error::other)?;
        self.write(path, &data)
    }

    fn write(&self, path: &Path, data: &[u8]) -> io::Result<()> {
        let path = self.dir.join(path);
        if let Some(parent) = path.parent() {
            fs::create_dir_all(parent)?;
        }

        let mut tmp = path.clone().into_os_string();
        tmp.push(".tmp");
        fs::write(&tmp, data)?;
        fs::rename(&tmp, &path)?;

        tracing::debug!("SPI dump: {} ({} bytes)", path.display(), data.len());
        Ok(())
    }
}

// unix timestamp -> "YYYYMMDDTHHMM" (UTC)
fn format_utc(ts: i64) -> String {
    let days = ts.div_euclid(86400);
    let secs = ts.rem_euclid(86400);

    // civil date from days since 1970-01-01 (H. Hinnant)
    let z = days + 719468;
    let era = z.div_euclid(146097);
    let doe = z.rem_euclid(146097);
    let yoe = (doe - doe / 1460 + doe / 36524 - doe / 146096) / 365;
    let doy = doe - (365 * yoe + yoe / 4 - yoe / 100);
    let mp = (5 * doy + 2) / 153;
    let day = doy - (153 * mp + 2) / 5 + 1;
    let month = if mp < 10 { mp + 3 } else { mp - 9 };
    let year = yoe + era * 400 + if month <= 2 { 1 } else { 0 };

    format!(
        "{:04}{:02}{:02}T{:02}{:02}",
        year,
        month,
        day,
        secs / 3600,
        secs % 3600 / 60
    )
}

#[cfg(test)]
mod tests {
    use super::*;
    use shared::dab::spi::model::MultimediaKind;

    #[test]
    fn writes_logos_and_raw_objects() {
        let dir = std::env::temp_dir().join(format!("edinburgh-spi-dump-{}", std::process::id()));
        fs::create_dir_all(&dir).unwrap();

        let logo = SpiServiceLogo {
            sid: 0x4F32,
            ecc: 0xE1,
            kind: Some(MultimediaKind::LogoUnrestricted),
            width: Some(128),
            height: Some(128),
            mimetype: "image/png".into(),
            content_name: "36ff0b24.png".into(),
            md5: String::new(),
            data: b"\x89PNG".to_vec(),
        };
        let mut dump = SpiDump::new(dir.clone());
        dump.handle(&DabEvent::SpiServiceLogoReceived(logo));
        dump.handle(&DabEvent::SpiRawObjectReceived(SpiRawObject {
            scid: 30,
            address: 1,
            transport_id: 7,
            content_name: Some("logos/x.png".into()),
            content_type: "2/3".into(),
            body: b"<!DOCTYPE html>".to_vec(),
        }));

        let path = dir.join("logos/e1.4f32/logo_unrestricted_128x128.png");
        assert_eq!(fs::read(&path).unwrap(), b"\x89PNG");
        assert!(!dir
            .join("logos/e1.4f32/logo_unrestricted_128x128.png.tmp")
            .exists());

        fs::remove_dir_all(&dir).unwrap();
    }

    #[test]
    fn formats_utc_timestamps() {
        assert_eq!(format_utc(0), "19700101T0000");
        // TS 102 371 annex C.2: 2003-12-18T17:00:00Z
        assert_eq!(format_utc(1071766800), "20031218T1700");
        assert_eq!(format_utc(1790833389), "20261001T0543");
    }
}
