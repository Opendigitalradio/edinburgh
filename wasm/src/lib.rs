use log::{self, Level};
use std::rc::Rc;
use wasm_bindgen::prelude::*;
use wasm_bindgen_futures::spawn_local;

use serde_wasm_bindgen::to_value;
use wasm_bindgen::JsValue;

use futures::lock::Mutex;
use futures::StreamExt;

use dablib::dab::bus::{init_event_bus, DabEvent};
use dablib::dab::spi::binary::Document;
use dablib::dab::spi::model::{ProgrammeInformation, ServiceInformation};
use dablib::dab::spi::SpiRawObject;
use dablib::dab::DabSource;
use dablib::utils;
use serde::Serialize;

/// decode a binary SPI object ("7/0" service information, "7/1" programme information)
#[wasm_bindgen(js_name = decodeSpiObject)]
pub fn decode_spi_object(content_type: &str, body: &[u8]) -> Result<JsValue, JsValue> {
    let doc = Document::decode(body).map_err(|e| JsValue::from_str(&e.to_string()))?;
    let value = match content_type {
        "7/0" => to_value(&ServiceInformation::from_document(&doc)),
        "7/1" => to_value(
            &ProgrammeInformation::from_document(&doc)
                .ok_or_else(|| JsValue::from_str("no schedule in object"))?,
        ),
        _ => return Err(JsValue::from_str("unsupported content type")),
    };
    value.map_err(|e| e.into())
}

// SPI carousel object metadata - the body is attached as Uint8Array
#[derive(Serialize)]
struct SpiObjectInfo<'a> {
    scid: u8,
    address: u16,
    transport_id: u16,
    content_name: Option<&'a str>,
    content_type: &'a str,
    size: usize,
    detected: &'static str,
}

impl<'a> From<&'a SpiRawObject> for SpiObjectInfo<'a> {
    fn from(o: &'a SpiRawObject) -> Self {
        Self {
            scid: o.scid,
            address: o.address,
            transport_id: o.transport_id,
            content_name: o.content_name.as_deref(),
            content_type: &o.content_type,
            size: o.body.len(),
            detected: o.detected(),
        }
    }
}

#[derive(Clone)]
#[wasm_bindgen]
pub struct EDI {
    inner: Rc<Mutex<DabSource>>,
    event_target: web_sys::EventTarget,
}

#[wasm_bindgen]
impl EDI {
    #[wasm_bindgen(constructor)]
    #[allow(clippy::new_without_default)]
    pub fn new() -> EDI {
        utils::set_panic_hook();
        let _ = console_log::init_with_level(Level::Info);

        let mut event_rx = init_event_bus();
        log::info!("EDI:init");

        let edi_source = Rc::new(Mutex::new(DabSource::new(None, None, None)));

        let event_target: web_sys::EventTarget =
            web_sys::EventTarget::new().unwrap().unchecked_into();

        let edi = EDI {
            inner: edi_source,
            event_target,
        };

        let edi_clone = edi.clone();

        spawn_local(async move {
            while let Some(event) = event_rx.next().await {
                let js_event = match &event {
                    DabEvent::EnsembleUpdated(ensemble) => {
                        let data = to_value(&ensemble).unwrap();
                        Some(Self::create_event("ensemble_updated", &data))
                    }
                    DabEvent::AacpFramesExtracted(aac) => {
                        let data = to_value(&aac).unwrap();
                        Some(Self::create_event("aac_segment", &data))
                    }
                    DabEvent::MotHeaderReceived(mot) => {
                        let data = to_value(&mot).unwrap();
                        Some(Self::create_event("mot_header", &data))
                    }
                    DabEvent::PadStatsUpdated(stats) => {
                        let data = to_value(&stats).unwrap();
                        Some(Self::create_event("pad_stats", &data))
                    }
                    DabEvent::MotProgress(progress) => {
                        let data = to_value(&progress).unwrap();
                        Some(Self::create_event("mot_progress", &data))
                    }
                    DabEvent::MotImageReceived(mot) => {
                        let data = to_value(&mot).unwrap();
                        Some(Self::create_event("mot_image", &data))
                    }
                    DabEvent::DlObjectReceived(dl) => {
                        let data = to_value(&dl).unwrap();
                        Some(Self::create_event("dl_object", &data))
                    }
                    DabEvent::SpiServiceInformationReceived(si) => {
                        let data = to_value(&si).unwrap();
                        Some(Self::create_event("spi_si", &data))
                    }
                    DabEvent::SpiProgrammeInformationReceived(pi) => {
                        let data = to_value(&pi).unwrap();
                        Some(Self::create_event("spi_pi", &data))
                    }
                    DabEvent::SpiServiceLogoReceived(logo) => {
                        let data = to_value(&logo).unwrap();
                        Some(Self::create_event("spi_logo", &data))
                    }
                    DabEvent::SpiCarouselStatusUpdated(status) => {
                        let data = to_value(&status).unwrap();
                        Some(Self::create_event("spi_status", &data))
                    }
                    DabEvent::SpiRawObjectReceived(object) => {
                        let data = to_value(&SpiObjectInfo::from(object)).unwrap();
                        // body as Uint8Array (serde would create a plain array of numbers)
                        let body = web_sys::js_sys::Uint8Array::from(object.body.as_slice());
                        let _ = web_sys::js_sys::Reflect::set(&data, &"body".into(), &body);
                        Some(Self::create_event("spi_object", &data))
                    }
                    _ => None,
                };

                if let Some(js_event) = js_event {
                    edi_clone.event_target.dispatch_event(&js_event).unwrap();
                }
            }
        });

        edi
    }

    fn create_event(name: &str, detail: &JsValue) -> web_sys::CustomEvent {
        let init = web_sys::CustomEventInit::new();
        init.set_detail(detail);
        web_sys::CustomEvent::new_with_event_init_dict(name, &init).unwrap()
    }

    #[wasm_bindgen]
    pub async fn feed(&self, data: &[u8]) -> Result<(), JsValue> {
        let data = data.to_vec();
        let mut inner = self.inner.lock().await;
        inner.feed(&data).await;
        Ok(())
    }

    #[wasm_bindgen]
    pub async fn reset(&self) -> Result<(), JsValue> {
        let mut inner = self.inner.lock().await;
        inner.reset();
        Ok(())
    }

    #[wasm_bindgen(js_name = addEventListener)]
    pub fn add_event_listener(&self, event: &str, cb: &web_sys::js_sys::Function) {
        self.event_target
            .add_event_listener_with_callback(event, cb)
            .unwrap();
    }

    #[wasm_bindgen(js_name = removeEventListener)]
    pub fn remove_event_listener(&self, event: &str, cb: &web_sys::js_sys::Function) {
        self.event_target
            .remove_event_listener_with_callback(event, cb)
            .unwrap();
    }
}
