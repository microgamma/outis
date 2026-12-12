//! Outis's protocol in a web page: identity, records and the ratchet.
//!
//! The page does the networking (js-libp2p); everything that signs, seals,
//! opens or verifies is `outis-core`, the same code the TUI runs. A
//! [`Device`] is this browser's identity: its libp2p and encryption keys,
//! made on first use and kept in `localStorage` under `outis/<profile>/`,
//! the wallet delegation once a wallet signed one, and the ratchet.
//!
//! Wire values cross as JSON strings, exactly as they travel.
//!
//! Only the keys a page needs to act stay here, as they do on disk for the
//! TUI: anyone who can run script on the page's origin can read them.

#![cfg(target_arch = "wasm32")]

use std::str::FromStr;

use alloy_primitives::Bytes;
use anyhow::{Context, Result, anyhow, ensure};
use libp2p::identity::Keypair;
use libp2p::{Multiaddr, PeerId};
use outis_core::wire::{Body, DirectAck, Letter};
use outis_core::{
    Address, Delegation, DelegationRequest, Envelope, InboxRecord, Ratchet, RatchetStore,
    StaticSecret,
};
use serde_json::{Value, json};
use wasm_bindgen::prelude::*;

#[wasm_bindgen(start)]
fn init() {
    console_error_panic_hook::set_once();
}

/// One profile's slice of `localStorage`.
#[derive(Clone)]
struct Storage {
    prefix: String,
}

impl Storage {
    fn new(profile: &str) -> Self {
        Self { prefix: format!("outis/{profile}/") }
    }

    fn local() -> Result<web_sys::Storage> {
        web_sys::window()
            .and_then(|w| w.local_storage().ok().flatten())
            .ok_or_else(|| anyhow!("this browser has no localStorage"))
    }

    fn get(&self, name: &str) -> Result<Option<String>> {
        Self::local()?.get_item(&format!("{}{name}", self.prefix)).map_err(js_error)
    }

    fn set(&self, name: &str, value: &str) -> Result<()> {
        Self::local()?.set_item(&format!("{}{name}", self.prefix), value).map_err(js_error)
    }

    fn remove(&self, name: &str) -> Result<()> {
        Self::local()?.remove_item(&format!("{}{name}", self.prefix)).map_err(js_error)
    }
}

/// The ratchet state in `localStorage`. Encrypted by the ratchet itself.
struct LocalRatchet(Storage);

impl RatchetStore for LocalRatchet {
    fn read(&self) -> Result<Option<String>> {
        self.0.get("ratchet.json")
    }

    fn write(&self, state: &str) -> Result<()> {
        self.0.set("ratchet.json", state)
    }
}

fn js_error(value: JsValue) -> anyhow::Error {
    anyhow!("{}", value.as_string().unwrap_or_else(|| format!("{value:?}")))
}

fn to_js(error: anyhow::Error) -> JsError {
    JsError::new(&format!("{error:#}"))
}

/// A fresh message id: random, the same on every device's copy.
#[wasm_bindgen(js_name = newMessageId)]
pub fn new_message_id() -> String {
    outis_core::wire::new_message_id()
}

/// This browser as an Outis device.
#[wasm_bindgen]
pub struct Device {
    storage: Storage,
    keypair: Keypair,
    secret: StaticSecret,
    me: PeerId,
    /// Loaded by [`Device::ready`], once the device is linked.
    ratchet: Option<Ratchet>,
    delegation: Option<Delegation>,
    /// Relays keep the newest record per device by `issued_at`; two records
    /// this device issues must never share one.
    last_issued: u64,
}

#[wasm_bindgen]
impl Device {
    /// Opens profile `profile`, making its keys on first use.
    #[wasm_bindgen(constructor)]
    pub fn new(profile: &str) -> Result<Device, JsError> {
        Self::open_profile(profile).map_err(to_js)
    }

    fn open_profile(profile: &str) -> Result<Device> {
        let storage = Storage::new(profile);
        let keypair = match storage.get("device.key")? {
            Some(hex) => Keypair::from_protobuf_encoding(&hex::decode(hex)?)
                .context("device.key is not a libp2p keypair")?,
            None => {
                let keypair = Keypair::generate_ed25519();
                storage.set("device.key", &hex::encode(keypair.to_protobuf_encoding()?))?;
                keypair
            }
        };
        let secret = match storage.get("encryption.key")? {
            Some(hex) => {
                let bytes: [u8; 32] = hex::decode(hex)?
                    .try_into()
                    .map_err(|_| anyhow!("encryption.key is not a 32-byte key"))?;
                StaticSecret::from(bytes)
            }
            None => {
                let secret = outis_core::generate_encryption_secret();
                storage.set("encryption.key", &hex::encode(secret.as_bytes()))?;
                secret
            }
        };
        let me = keypair.public().to_peer_id();
        Ok(Device { storage, keypair, secret, me, ratchet: None, delegation: None, last_issued: 0 })
    }

    #[wasm_bindgen(getter, js_name = peerId)]
    pub fn peer_id(&self) -> String {
        self.me.to_string()
    }

    /// The libp2p key, protobuf-encoded, for the page's libp2p node: the
    /// same identity the delegation names.
    #[wasm_bindgen(js_name = privateKey)]
    pub fn private_key(&self) -> Result<Vec<u8>, JsError> {
        self.keypair.to_protobuf_encoding().map_err(|e| JsError::new(&e.to_string()))
    }

    /// The wallet this device acts for, once linked.
    #[wasm_bindgen(getter)]
    pub fn address(&self) -> Option<String> {
        self.stored_delegation().ok().flatten().map(|d| d.address().to_string())
    }

    fn stored_delegation(&self) -> Result<Option<Delegation>> {
        self.storage.get("delegation.json")?.map(|j| Ok(serde_json::from_str(&j)?)).transpose()
    }

    /// The message `address`'s wallet signs (EIP-191 `personal_sign`) to
    /// link this device. Kept until [`Device::link`] gets the signature.
    #[wasm_bindgen(js_name = linkMessage)]
    pub fn link_message(&self, address: &str) -> Result<String, JsError> {
        let run = || -> Result<String> {
            let address = Address::from_str(address).context("not a wallet address")?;
            let request = DelegationRequest::new(
                address,
                self.me,
                x25519_dalek::PublicKey::from(&self.secret).to_bytes(),
            );
            self.storage.set("delegation.pending.json", &serde_json::to_string(&request)?)?;
            Ok(request.message())
        };
        run().map_err(to_js)
    }

    /// Completes the link with the wallet's signature of
    /// [`Device::link_message`]; returns the address now linked.
    pub fn link(&self, signature: &str) -> Result<String, JsError> {
        let run = || -> Result<String> {
            let pending = self
                .storage
                .get("delegation.pending.json")?
                .context("no link under way: ask for the message first")?;
            let request: DelegationRequest = serde_json::from_str(&pending)?;
            let signature = Bytes::from_str(signature.trim()).context("not a hex signature")?;
            let delegation = request.complete(signature).context("the signature does not match")?;
            self.storage.set("delegation.json", &serde_json::to_string(&delegation)?)?;
            self.storage.remove("delegation.pending.json")?;
            Ok(delegation.address().to_string())
        };
        run().map_err(to_js)
    }

    /// Checks the delegation against this device's keys and loads the
    /// ratchet: everything below needs it.
    pub fn ready(&mut self) -> Result<(), JsError> {
        let mut run = || -> Result<()> {
            let delegation =
                self.stored_delegation()?.context("link the device to a wallet first")?;
            delegation
                .verify_for(&self.me)
                .context("delegation does not match this device's key")?;
            ensure!(
                delegation.encryption_key()?
                    == x25519_dalek::PublicKey::from(&self.secret).to_bytes(),
                "delegation names another encryption key: link this device again"
            );
            let store: Box<dyn RatchetStore> = Box::new(LocalRatchet(self.storage.clone()));
            self.ratchet = Some(Ratchet::load_from(store, &self.secret).context("ratchet state")?);
            self.delegation = Some(delegation);
            Ok(())
        };
        run().map_err(to_js)
    }

    fn linked(&mut self) -> Result<(&mut Ratchet, &Delegation)> {
        match (&mut self.ratchet, &self.delegation) {
            (Some(ratchet), Some(delegation)) => Ok((ratchet, delegation)),
            _ => Err(anyhow!("the device is not ready")),
        }
    }

    /// This device's inbox record naming `relays` (multiaddrs ending in
    /// `/p2p/<relay>`), as JSON: what a relay's `Publish` takes.
    pub fn record(&mut self, relays: Vec<String>) -> Result<String, JsError> {
        let mut run = || -> Result<String> {
            let relays = relays
                .iter()
                .map(|r| Multiaddr::from_str(r))
                .collect::<Result<Vec<_>, _>>()
                .context("not a relay address")?;
            self.last_issued = outis_core::now_millis().max(self.last_issued + 1);
            let issued = self.last_issued;
            let keypair = self.keypair.clone();
            let (ratchet, delegation) = self.linked()?;
            let record = InboxRecord::issued_at(
                &keypair,
                delegation.clone(),
                &relays,
                ratchet.keys(),
                issued,
            )?;
            Ok(serde_json::to_string(&record)?)
        };
        run().map_err(to_js)
    }

    /// Seals letter `id` with `body` (JSON, a wire `Body`) to every device
    /// of `to` in `records` (JSON, a relay's `Records`) except this one, or
    /// to device `only`. Returns JSON `[{ device, envelope, relays }]`; a
    /// record that does not verify is skipped.
    pub fn seal(
        &mut self,
        records: &str,
        to: &str,
        id: &str,
        body: &str,
        only: Option<String>,
    ) -> Result<String, JsError> {
        let mut run = || -> Result<String> {
            let records: Vec<InboxRecord> = serde_json::from_str(records)?;
            let to = Address::from_str(to).context("not a wallet address")?;
            let body: Body = serde_json::from_str(body).context("not a letter body")?;
            let me = self.me;
            let keypair = self.keypair.clone();
            let (ratchet, delegation) = self.linked()?;
            let mut sealed = Vec::new();
            for record in records {
                let Ok(device) = record.verify() else { continue };
                if device == me
                    || record.address() != to
                    || only.as_ref().is_some_and(|only| *only != device.to_string())
                {
                    continue;
                }
                let letter = Letter::write(
                    &keypair,
                    delegation.clone(),
                    device,
                    id.to_owned(),
                    body.clone(),
                    ratchet.keys().identity,
                )?;
                let envelope = ratchet.seal(
                    me,
                    device,
                    &record.delegation.encryption_key()?,
                    &record.ratchet,
                    &letter.to_bytes()?,
                )?;
                let relays: Vec<String> =
                    record.relays()?.iter().map(ToString::to_string).collect();
                sealed.push(json!({
                    "device": device.to_string(),
                    "envelope": envelope,
                    "relays": relays,
                }));
            }
            Ok(Value::Array(sealed).to_string())
        };
        run().map_err(to_js)
    }

    /// Opens and authenticates an envelope (JSON) addressed to this device.
    /// Returns JSON `{ from, device, id, sentAt, body }`; a copy from
    /// another wallet is refused here.
    pub fn open(&mut self, envelope: &str) -> Result<String, JsError> {
        let mut run = || -> Result<String> {
            let envelope: Envelope = serde_json::from_str(envelope)?;
            let (me, secret) = (self.me, self.secret.clone());
            let (ratchet, delegation) = self.linked()?;
            let mine = delegation.address();
            let (from, device, letter) = Letter::open(ratchet, &secret, &me, &envelope)?;
            // Only our own wallet may tell us what "we" sent.
            if matches!(letter.body, Body::Copy { .. }) {
                ensure!(from == mine, "a copy from another wallet");
            }
            Ok(json!({
                "from": from.to_string(),
                "device": device.to_string(),
                "id": letter.id,
                "sentAt": letter.sent_at,
                "body": letter.body,
            })
            .to_string())
        };
        run().map_err(to_js)
    }

    /// The answer to a direct letter, as JSON: this device's delegation.
    pub fn ack(&mut self) -> Result<String, JsError> {
        let mut run = || -> Result<String> {
            let (_, delegation) = self.linked()?;
            Ok(serde_json::to_string(&DirectAck { by: delegation.clone() })?)
        };
        run().map_err(to_js)
    }
}

/// The address a direct letter's ack (JSON) proves `peer` acts for.
#[wasm_bindgen(js_name = verifyAck)]
pub fn verify_ack(ack: &str, peer: &str) -> Result<String, JsError> {
    let run = || -> Result<String> {
        let ack: DirectAck = serde_json::from_str(ack)?;
        let peer = PeerId::from_str(peer).context("not a device id")?;
        Ok(ack.by.verify_for(&peer)?.to_string())
    };
    run().map_err(to_js)
}
