//! End to end: a real relay and real peers over loopback TCP, in-process.
//!
//! Each test drives peers through the same `Handle` a frontend uses and
//! asserts on the `Event`s they emit — the observable contract, not the
//! internals.

use std::path::Path;
use std::time::Duration;

use alloy_signer::SignerSync;
use alloy_signer_local::PrivateKeySigner;
use libp2p::Multiaddr;
use libp2p::identity::Keypair;
use outis_core::{Address, Bytes, Delegation, DelegationRequest, StaticSecret};
use outis_peer::{Config, Event, Handle, Via};
use outis_relay::Relay;

const TIMEOUT: Duration = Duration::from_secs(15);

/// A device's keys and delegation, kept so the same device can go offline
/// and come back.
#[derive(Clone)]
struct Device {
    keypair: Keypair,
    secret: StaticSecret,
    delegation: Delegation,
    /// Its ratchet state, kept across restarts like a real profile. Never
    /// deleted: a test drops the `Device` while its peer still runs.
    ratchet: std::path::PathBuf,
}

impl Device {
    fn of(wallet: &PrivateKeySigner) -> Self {
        let keypair = Keypair::generate_ed25519();
        let secret = outis_core::generate_encryption_secret();
        let request = DelegationRequest::new(
            wallet.address(),
            keypair.public().to_peer_id(),
            x25519_dalek::PublicKey::from(&secret).to_bytes(),
        );
        let signature = wallet.sign_message_sync(request.message().as_bytes()).unwrap();
        let delegation = request.complete(Bytes::from(signature.as_bytes().to_vec())).unwrap();
        Self {
            keypair,
            secret,
            delegation,
            ratchet: tempfile::tempdir().unwrap().keep().join("ratchet.json"),
        }
    }

    /// Starts the device against `relay` and waits until others can reach it.
    async fn online(&self, relay: &Relay) -> Handle {
        self.online_at(relay.addrs()[0].clone()).await
    }

    /// Starts the device against a relay address written by hand.
    async fn online_at(&self, relay: Multiaddr) -> Handle {
        self.online_on(vec![relay]).await
    }

    /// Starts the device on several relays at once.
    async fn online_on(&self, relays: Vec<Multiaddr>) -> Handle {
        let mut config = Config::new(
            self.keypair.clone(),
            self.secret.clone(),
            self.delegation.clone(),
            self.ratchet.clone(),
            relays,
        );
        config.listen = vec!["/ip4/127.0.0.1/tcp/0".parse().unwrap()];
        config.mailbox_poll = Duration::from_millis(300);
        let mut handle = outis_peer::spawn(config).unwrap();
        expect(&mut handle, |e| matches!(e, Event::Reachable)).await;
        handle
    }

    fn peer_id(&self) -> libp2p::PeerId {
        self.keypair.public().to_peer_id()
    }
}

async fn relay(dir: &Path, keypair: Keypair) -> Relay {
    relay_on(dir, keypair, "/ip4/127.0.0.1/tcp/0").await
}

async fn relay_on(dir: &Path, keypair: Keypair, listen: &str) -> Relay {
    spawn_relay(dir, keypair, listen, Vec::new()).await
}

/// A relay that joins the directory network through `peers`.
async fn federated(dir: &Path, peers: &[&Relay]) -> Relay {
    let peers = peers.iter().map(|r| r.addrs()[0].clone()).collect();
    spawn_relay(dir, Keypair::generate_ed25519(), "/ip4/127.0.0.1/tcp/0", peers).await
}

async fn spawn_relay(dir: &Path, keypair: Keypair, listen: &str, peers: Vec<Multiaddr>) -> Relay {
    outis_relay::spawn(outis_relay::Config {
        keypair,
        listen: vec![listen.parse().unwrap()],
        external: Vec::new(),
        data_dir: dir.to_owned(),
        peers,
        chain: None,
        home: false,
        tls: None,
    })
    .await
    .unwrap()
}

/// The TCP port a relay listens on.
fn port(relay: &Relay) -> u16 {
    relay.addrs()[0]
        .iter()
        .find_map(|p| match p {
            libp2p::multiaddr::Protocol::Tcp(port) => Some(port),
            _ => None,
        })
        .unwrap()
}

/// Waits for the first event matching `predicate`, skipping others.
async fn expect(handle: &mut Handle, predicate: impl Fn(&Event) -> bool) -> Event {
    tokio::time::timeout(TIMEOUT, async {
        loop {
            let event = handle.next_event().await.expect("peer stopped");
            if predicate(&event) {
                return event;
            }
        }
    })
    .await
    .expect("timed out waiting for event")
}

/// Every event emitted during `window`.
async fn drain(handle: &mut Handle, window: Duration) -> Vec<Event> {
    let mut events = Vec::new();
    let _ = tokio::time::timeout(window, async {
        while let Some(event) = handle.next_event().await {
            events.push(event);
        }
    })
    .await;
    events
}

fn received(handle_events: &[Event]) -> Vec<&Event> {
    handle_events.iter().filter(|e| matches!(e, Event::Received { .. })).collect()
}

fn address(wallet: &PrivateKeySigner) -> Address {
    wallet.address()
}

fn unix_now() -> u64 {
    std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).unwrap().as_secs()
}

/// The event with its outcome time zeroed, for whole-value comparison.
fn timeless(event: Event) -> Event {
    match event {
        Event::Sent { id, to, device, via, .. } => Event::Sent { id, to, device, via, at: 0 },
        Event::NoDevices { id, to, .. } => Event::NoDevices { id, to, at: 0 },
        Event::Undeliverable { id, to, device, reason, .. } => {
            Event::Undeliverable { id, to, device, reason, at: 0 }
        }
        other => other,
    }
}

#[tokio::test]
async fn delivers_directly_when_both_are_online() {
    let dir = tempfile::tempdir().unwrap();
    let relay = relay(dir.path(), Keypair::generate_ed25519()).await;
    let (alice_wallet, bob_wallet) = (PrivateKeySigner::random(), PrivateKeySigner::random());
    let mut alice = Device::of(&alice_wallet).online(&relay).await;
    let bob_device = Device::of(&bob_wallet);
    let mut bob = bob_device.online(&relay).await;

    let before = unix_now();
    let id = alice.send(address(&bob_wallet), "hello nobody");

    let sent = expect(&mut alice, |e| matches!(e, Event::Sent { .. })).await;
    assert_eq!(
        timeless(sent.clone()),
        Event::Sent {
            id,
            to: address(&bob_wallet),
            device: bob_device.peer_id(),
            via: Via::Direct,
            at: 0
        }
    );
    assert!(matches!(sent, Event::Sent { at, .. } if (before..=unix_now()).contains(&at)));
    match expect(&mut bob, |e| matches!(e, Event::Received { .. })).await {
        Event::Received { from, text, via, sent_at, received_at, .. } => {
            assert_eq!(from, address(&alice_wallet));
            assert_eq!(text, "hello nobody");
            assert_eq!(via, Via::Direct);
            assert!(before <= sent_at && sent_at <= received_at && received_at <= unix_now());
        }
        _ => unreachable!(),
    }
}

#[tokio::test]
async fn outcomes_name_the_message_they_answer() {
    let dir = tempfile::tempdir().unwrap();
    let relay = relay(dir.path(), Keypair::generate_ed25519()).await;
    let bob_wallet = PrivateKeySigner::random();
    let mut alice = Device::of(&PrivateKeySigner::random()).online(&relay).await;
    let _bob = Device::of(&bob_wallet).online(&relay).await;
    let nobody = address(&PrivateKeySigner::random());

    // In flight together, to different fates.
    let to_bob = alice.send(address(&bob_wallet), "one");
    let to_nobody = alice.send(nobody, "two");
    assert_ne!(to_bob, to_nobody);

    let mut seen = Vec::new();
    for _ in 0..2 {
        seen.push(
            expect(&mut alice, |e| matches!(e, Event::Sent { .. } | Event::NoDevices { .. })).await,
        );
    }
    assert!(seen.iter().any(|e| matches!(e, Event::Sent { id, .. } if *id == to_bob)));
    assert!(seen.iter().any(|e| matches!(e, Event::NoDevices { id, .. } if *id == to_nobody)));
}

#[tokio::test]
async fn offline_recipient_gets_mail_exactly_once_when_back() {
    let dir = tempfile::tempdir().unwrap();
    let relay = relay(dir.path(), Keypair::generate_ed25519()).await;
    let (alice_wallet, bob_wallet) = (PrivateKeySigner::random(), PrivateKeySigner::random());
    let bob_device = Device::of(&bob_wallet);

    // Bob has been online once, so the relay knows where he receives.
    bob_device.online(&relay).await.shutdown();

    let mut alice = Device::of(&alice_wallet).online(&relay).await;
    let id = alice.send(address(&bob_wallet), "written while you were away");
    let sent =
        expect(&mut alice, |e| matches!(e, Event::Sent { .. } | Event::Undeliverable { .. })).await;
    assert_eq!(
        timeless(sent),
        Event::Sent {
            id,
            to: address(&bob_wallet),
            device: bob_device.peer_id(),
            via: Via::Mailbox,
            at: 0
        }
    );

    let mut bob = bob_device.online(&relay).await;
    // Several 300ms polls: a duplicate would surface here.
    let events = drain(&mut bob, Duration::from_secs(2)).await;
    let mail = received(&events);
    assert_eq!(mail.len(), 1, "expected exactly one delivery, got {events:?}");
    match mail[0] {
        Event::Received { from, text, via, .. } => {
            assert_eq!(*from, address(&alice_wallet));
            assert_eq!(text, "written while you were away");
            assert_eq!(*via, Via::Mailbox);
        }
        _ => unreachable!(),
    }
}

#[tokio::test]
async fn relay_stores_only_ciphertext() {
    let dir = tempfile::tempdir().unwrap();
    let relay = relay(dir.path(), Keypair::generate_ed25519()).await;
    let bob_wallet = PrivateKeySigner::random();
    Device::of(&bob_wallet).online(&relay).await.shutdown();

    let mut alice = Device::of(&PrivateKeySigner::random()).online(&relay).await;
    // Not hex: the mailbox stores ciphertext as hex, where any digit run can occur by chance.
    alice.send(address(&bob_wallet), "the secret is xyzzy-plugh");
    expect(&mut alice, |e| matches!(e, Event::Sent { via: Via::Mailbox, .. })).await;

    let mut files = 0;
    for entry in walk(&dir.path().join("mailbox")) {
        files += 1;
        let bytes = std::fs::read(&entry).unwrap();
        assert!(
            !String::from_utf8_lossy(&bytes).contains("xyzzy-plugh"),
            "plaintext on the relay in {}",
            entry.display()
        );
    }
    assert_eq!(files, 1);
}

#[tokio::test]
async fn mail_survives_a_relay_restart() {
    let dir = tempfile::tempdir().unwrap();
    let relay_key = Keypair::generate_ed25519();
    let first = relay(dir.path(), relay_key.clone()).await;
    let (alice_wallet, bob_wallet) = (PrivateKeySigner::random(), PrivateKeySigner::random());
    let bob_device = Device::of(&bob_wallet);
    bob_device.online(&first).await.shutdown();

    let mut alice = Device::of(&alice_wallet).online(&first).await;
    alice.send(address(&bob_wallet), "still here?");
    expect(&mut alice, |e| matches!(e, Event::Sent { via: Via::Mailbox, .. })).await;
    alice.shutdown();
    first.shutdown();

    let second = relay(dir.path(), relay_key).await;
    let mut bob = bob_device.online(&second).await;
    match expect(&mut bob, |e| matches!(e, Event::Received { .. })).await {
        Event::Received { text, via, .. } => {
            assert_eq!(text, "still here?");
            assert_eq!(via, Via::Mailbox);
        }
        _ => unreachable!(),
    }
}

#[tokio::test]
async fn every_device_of_an_address_receives() {
    let dir = tempfile::tempdir().unwrap();
    let relay = relay(dir.path(), Keypair::generate_ed25519()).await;
    let (alice_wallet, bob_wallet) = (PrivateKeySigner::random(), PrivateKeySigner::random());
    let mut laptop = Device::of(&alice_wallet).online(&relay).await;
    let mut phone = Device::of(&alice_wallet).online(&relay).await;
    let mut bob = Device::of(&bob_wallet).online(&relay).await;

    bob.send(address(&alice_wallet), "to all of you");

    for device in [&mut laptop, &mut phone] {
        match expect(device, |e| matches!(e, Event::Received { .. })).await {
            Event::Received { from, text, .. } => {
                assert_eq!(from, address(&bob_wallet));
                assert_eq!(text, "to all of you");
            }
            _ => unreachable!(),
        }
    }
    let first = expect(&mut bob, |e| matches!(e, Event::Sent { .. })).await;
    let second = expect(&mut bob, |e| matches!(e, Event::Sent { .. })).await;
    assert_ne!(first, second, "both devices should be acked separately");
}

#[tokio::test]
async fn unknown_address_has_no_devices() {
    let dir = tempfile::tempdir().unwrap();
    let relay = relay(dir.path(), Keypair::generate_ed25519()).await;
    let mut alice = Device::of(&PrivateKeySigner::random()).online(&relay).await;
    let nobody = address(&PrivateKeySigner::random());

    let id = alice.send(nobody, "anyone there?");
    assert_eq!(
        timeless(expect(&mut alice, |e| matches!(e, Event::NoDevices { .. })).await),
        Event::NoDevices { id, to: nobody, at: 0 }
    );
}

#[tokio::test]
async fn refuses_to_start_with_a_delegation_for_another_device() {
    let dir = tempfile::tempdir().unwrap();
    let relay = relay(dir.path(), Keypair::generate_ed25519()).await;
    let wallet = PrivateKeySigner::random();
    let mut device = Device::of(&wallet);
    device.delegation = Device::of(&wallet).delegation;

    let config = Config::new(
        device.keypair,
        device.secret,
        device.delegation,
        device.ratchet,
        [relay.addrs()[0].clone()],
    );
    assert!(outis_peer::spawn(config).is_err());
}

fn walk(dir: &Path) -> Vec<std::path::PathBuf> {
    let mut out = Vec::new();
    for entry in std::fs::read_dir(dir).unwrap() {
        let path = entry.unwrap().path();
        if path.is_dir() {
            out.extend(walk(&path));
        } else {
            out.push(path);
        }
    }
    out
}

#[tokio::test]
async fn reaches_a_websocket_relay_by_localhost_name_without_its_id() {
    // The local stack's shape: Traefik in front, a *.localhost host name,
    // and a relay id the peer has never been told.
    let dir = tempfile::tempdir().unwrap();
    let relay = relay_on(dir.path(), Keypair::generate_ed25519(), "/ip4/127.0.0.1/tcp/0/ws").await;
    let url: Multiaddr =
        format!("/dns4/relay.test.outis.localhost/tcp/{}/ws", port(&relay)).parse().unwrap();
    let (alice_wallet, bob_wallet) = (PrivateKeySigner::random(), PrivateKeySigner::random());
    let alice = Device::of(&alice_wallet).online_at(url.clone()).await;
    let mut bob = Device::of(&bob_wallet).online_at(url).await;

    alice.send(address(&bob_wallet), "over websocket");
    match expect(&mut bob, |e| matches!(e, Event::Received { .. })).await {
        Event::Received { from, text, .. } => {
            assert_eq!(from, address(&alice_wallet));
            assert_eq!(text, "over websocket");
        }
        _ => unreachable!(),
    }
}

#[tokio::test]
async fn reconnects_when_the_relay_comes_back() {
    let dir = tempfile::tempdir().unwrap();
    let relay_key = Keypair::generate_ed25519();
    let first = relay(dir.path(), relay_key.clone()).await;
    let addr = first.addrs()[0].clone();
    let listen = format!("/ip4/127.0.0.1/tcp/{}", port(&first));
    let bob_wallet = PrivateKeySigner::random();
    let mut bob = Device::of(&bob_wallet).online(&first).await;

    first.shutdown();
    expect(&mut bob, |e| matches!(e, Event::Offline)).await;

    let _second = relay_on(dir.path(), relay_key, &listen).await;
    expect(&mut bob, |e| matches!(e, Event::Reachable)).await;

    // Reachable again for real: a new sender finds and reaches him.
    let alice = Device::of(&PrivateKeySigner::random()).online_at(addr).await;
    alice.send(address(&bob_wallet), "welcome back");
    match expect(&mut bob, |e| matches!(e, Event::Received { .. })).await {
        Event::Received { text, .. } => assert_eq!(text, "welcome back"),
        _ => unreachable!(),
    }
}

#[tokio::test]
async fn mailbox_message_comes_back_with_a_delivered_receipt() {
    let dir = tempfile::tempdir().unwrap();
    let relay = relay(dir.path(), Keypair::generate_ed25519()).await;
    let bob_wallet = PrivateKeySigner::random();
    let bob_device = Device::of(&bob_wallet);
    bob_device.online(&relay).await.shutdown();

    let mut alice = Device::of(&PrivateKeySigner::random()).online(&relay).await;
    let id = alice.send(address(&bob_wallet), "while you were out");
    expect(&mut alice, |e| matches!(e, Event::Sent { via: Via::Mailbox, .. })).await;

    let mut bob = bob_device.online(&relay).await;
    match expect(&mut bob, |e| matches!(e, Event::Received { .. })).await {
        Event::Received { id: received, .. } => {
            assert_eq!(received, id, "ids must match end to end")
        }
        _ => unreachable!(),
    }
    match expect(&mut alice, |e| matches!(e, Event::Receipt { .. })).await {
        Event::Receipt { id: about, from, device, kind, .. } => {
            assert_eq!(about, id);
            assert_eq!(from, address(&bob_wallet));
            assert_eq!(device, bob_device.peer_id());
            assert_eq!(kind, outis_peer::ReceiptKind::Delivered);
        }
        _ => unreachable!(),
    }
}

#[tokio::test]
async fn read_receipt_reaches_the_sender_and_direct_mail_needs_no_delivered_receipt() {
    let dir = tempfile::tempdir().unwrap();
    let relay = relay(dir.path(), Keypair::generate_ed25519()).await;
    let (alice_wallet, bob_wallet) = (PrivateKeySigner::random(), PrivateKeySigner::random());
    let mut alice = Device::of(&alice_wallet).online(&relay).await;
    let mut bob = Device::of(&bob_wallet).online(&relay).await;

    let id = alice.send(address(&bob_wallet), "seen?");
    let (from, device, received) =
        match expect(&mut bob, |e| matches!(e, Event::Received { .. })).await {
            Event::Received { id, from, device, via, .. } => {
                assert_eq!(via, Via::Direct);
                (from, device, id)
            }
            _ => unreachable!(),
        };
    assert_eq!(received, id);
    assert_eq!(from, address(&alice_wallet));

    bob.mark_read(from, device, received);
    let events = drain(&mut alice, Duration::from_secs(2)).await;
    let receipts: Vec<_> = events.iter().filter(|e| matches!(e, Event::Receipt { .. })).collect();
    assert_eq!(receipts.len(), 1, "expected exactly a read receipt, got {events:?}");
    assert!(matches!(
        receipts[0],
        Event::Receipt { id: about, kind: outis_peer::ReceiptKind::Read, .. } if *about == id
    ));
}

#[tokio::test]
async fn what_i_send_shows_up_on_my_other_devices() {
    let dir = tempfile::tempdir().unwrap();
    let relay = relay(dir.path(), Keypair::generate_ed25519()).await;
    let (alice_wallet, bob_wallet) = (PrivateKeySigner::random(), PrivateKeySigner::random());
    let laptop_device = Device::of(&alice_wallet);
    let mut laptop = laptop_device.online(&relay).await;
    let mut phone = Device::of(&alice_wallet).online(&relay).await;
    let mut bob = Device::of(&bob_wallet).online(&relay).await;

    let id = laptop.send(address(&bob_wallet), "from the laptop");

    match expect(&mut phone, |e| matches!(e, Event::SentElsewhere { .. })).await {
        Event::SentElsewhere { id: copy, to, device, text, .. } => {
            assert_eq!(copy, id, "the copy keeps the message's id");
            assert_eq!(to, address(&bob_wallet));
            assert_eq!(device, laptop_device.peer_id());
            assert_eq!(text, "from the laptop");
        }
        _ => unreachable!(),
    }
    let bob_events = drain(&mut bob, Duration::from_millis(800)).await;
    assert_eq!(received(&bob_events).len(), 1, "bob gets it once: {bob_events:?}");

    // The copy is silent: the sender sees one outcome, for Bob's device.
    let laptop_events = drain(&mut laptop, Duration::from_millis(800)).await;
    let outcomes: Vec<_> = laptop_events
        .iter()
        .filter(|e| {
            matches!(e, Event::Sent { .. } | Event::NoDevices { .. } | Event::Undeliverable { .. })
        })
        .collect();
    assert_eq!(outcomes.len(), 1, "{laptop_events:?}");
    assert!(matches!(outcomes[0], Event::Sent { to, .. } if *to == address(&bob_wallet)));
}

#[tokio::test]
async fn an_offline_device_of_mine_gets_the_copy_from_its_mailbox() {
    let dir = tempfile::tempdir().unwrap();
    let relay = relay(dir.path(), Keypair::generate_ed25519()).await;
    let (alice_wallet, bob_wallet) = (PrivateKeySigner::random(), PrivateKeySigner::random());
    let phone_device = Device::of(&alice_wallet);
    phone_device.online(&relay).await.shutdown();
    let laptop = Device::of(&alice_wallet).online(&relay).await;
    let _bob = Device::of(&bob_wallet).online(&relay).await;

    let id = laptop.send(address(&bob_wallet), "catch up later");
    tokio::time::sleep(Duration::from_millis(500)).await;

    let mut phone = phone_device.online(&relay).await;
    match expect(&mut phone, |e| matches!(e, Event::SentElsewhere { .. })).await {
        Event::SentElsewhere { id: copy, text, .. } => {
            assert_eq!(copy, id);
            assert_eq!(text, "catch up later");
        }
        _ => unreachable!(),
    }
}

#[tokio::test]
async fn a_single_device_sender_sees_no_outcome_for_the_copy() {
    let dir = tempfile::tempdir().unwrap();
    let relay = relay(dir.path(), Keypair::generate_ed25519()).await;
    let bob_wallet = PrivateKeySigner::random();
    let mut alice = Device::of(&PrivateKeySigner::random()).online(&relay).await;
    let _bob = Device::of(&bob_wallet).online(&relay).await;

    alice.send(address(&bob_wallet), "only me");
    let events = drain(&mut alice, Duration::from_millis(1500)).await;
    assert!(!events.iter().any(|e| matches!(e, Event::NoDevices { .. })), "{events:?}");
    assert_eq!(events.iter().filter(|e| matches!(e, Event::Sent { .. })).count(), 1, "{events:?}");
}

/// Sends until the relays have shared the recipient's record: gossip runs
/// alongside the recipient's `Reachable`, not before it. Returns the first
/// outcome that is not `NoDevices`.
async fn send_once_known(handle: &mut Handle, to: Address, text: &str) -> Event {
    tokio::time::timeout(TIMEOUT, async {
        loop {
            handle.send(to, text);
            let outcome = expect(handle, |e| {
                matches!(
                    e,
                    Event::Sent { .. } | Event::NoDevices { .. } | Event::Undeliverable { .. }
                )
            })
            .await;
            if !matches!(outcome, Event::NoDevices { .. }) {
                return outcome;
            }
            tokio::time::sleep(Duration::from_millis(100)).await;
        }
    })
    .await
    .expect("the record never reached the sender's relay")
}

#[tokio::test]
async fn finds_a_device_registered_on_another_relay() {
    let (dir_a, dir_b) = (tempfile::tempdir().unwrap(), tempfile::tempdir().unwrap());
    let relay_a = relay(dir_a.path(), Keypair::generate_ed25519()).await;
    let relay_b = federated(dir_b.path(), &[&relay_a]).await;
    let (alice_wallet, bob_wallet) = (PrivateKeySigner::random(), PrivateKeySigner::random());
    let mut alice = Device::of(&alice_wallet).online(&relay_a).await;
    let mut bob = Device::of(&bob_wallet).online(&relay_b).await;

    let sent = send_once_known(&mut alice, address(&bob_wallet), "across relays").await;
    assert!(matches!(sent, Event::Sent { via: Via::Direct, .. }), "{sent:?}");
    match expect(&mut bob, |e| matches!(e, Event::Received { .. })).await {
        Event::Received { from, text, .. } => {
            assert_eq!(from, address(&alice_wallet));
            assert_eq!(text, "across relays");
        }
        _ => unreachable!(),
    }
}

#[tokio::test]
async fn mail_waits_on_the_senders_relay_and_is_pushed_when_the_recipient_is_back() {
    let (dir_a, dir_b) = (tempfile::tempdir().unwrap(), tempfile::tempdir().unwrap());
    let relay_a = relay(dir_a.path(), Keypair::generate_ed25519()).await;
    let relay_b = federated(dir_b.path(), &[&relay_a]).await;
    let (alice_wallet, bob_wallet) = (PrivateKeySigner::random(), PrivateKeySigner::random());
    let bob_device = Device::of(&bob_wallet);
    bob_device.online(&relay_b).await.shutdown();

    let mut alice = Device::of(&alice_wallet).online(&relay_a).await;
    let sent = send_once_known(&mut alice, address(&bob_wallet), "kept on my relay").await;
    assert!(matches!(sent, Event::Sent { via: Via::Mailbox, .. }), "{sent:?}");
    assert_eq!(held(dir_a.path(), &bob_device), 1, "not waiting on the sender's relay");
    assert_eq!(held(dir_b.path(), &bob_device), 0, "mail travelled between relays");

    // Bob only ever connects to relay B; A pushes it to him there.
    let mut bob = bob_device.online(&relay_b).await;
    let events = drain(&mut bob, Duration::from_secs(2)).await;
    let mail = received(&events);
    assert_eq!(mail.len(), 1, "expected exactly one delivery, got {events:?}");
    assert!(
        matches!(mail[0], Event::Received { text, via: Via::Mailbox, .. } if text == "kept on my relay")
    );
    assert_eq!(held(dir_a.path(), &bob_device), 0, "pushed mail not deleted");
}

/// Envelopes a relay holds for `device`.
fn held(relay_dir: &Path, device: &Device) -> usize {
    std::fs::read_dir(relay_dir.join("mailbox").join(device.peer_id().to_string()))
        .map(|d| d.count())
        .unwrap_or(0)
}

#[tokio::test]
async fn stays_reachable_while_one_of_its_relays_is_down() {
    let (dir_a, dir_b) = (tempfile::tempdir().unwrap(), tempfile::tempdir().unwrap());
    let relay_a = relay(dir_a.path(), Keypair::generate_ed25519()).await;
    let relay_b = federated(dir_b.path(), &[&relay_a]).await;
    let (alice_wallet, bob_wallet) = (PrivateKeySigner::random(), PrivateKeySigner::random());
    let bob_addrs = vec![relay_a.addrs()[0].clone(), relay_b.addrs()[0].clone()];
    let mut bob = Device::of(&bob_wallet).online_on(bob_addrs).await;
    let mut alice = Device::of(&alice_wallet).online(&relay_b).await;

    relay_a.shutdown();
    let events = drain(&mut bob, Duration::from_secs(1)).await;
    assert!(!events.contains(&Event::Offline), "went offline with a relay left: {events:?}");

    let sent = send_once_known(&mut alice, address(&bob_wallet), "still here?").await;
    assert!(matches!(sent, Event::Sent { via: Via::Direct, .. }), "{sent:?}");
    expect(&mut bob, |e| matches!(e, Event::Received { text, .. } if text == "still here?")).await;
}

#[tokio::test]
async fn deposits_on_the_next_relay_when_the_first_is_down() {
    let (dir_a, dir_b) = (tempfile::tempdir().unwrap(), tempfile::tempdir().unwrap());
    let relay_a = relay(dir_a.path(), Keypair::generate_ed25519()).await;
    let relay_b = federated(dir_b.path(), &[&relay_a]).await;
    let (alice_wallet, bob_wallet) = (PrivateKeySigner::random(), PrivateKeySigner::random());
    let bob_device = Device::of(&bob_wallet);
    bob_device.online(&relay_b).await.shutdown();

    // Alice sends through A first; A goes down while she is online.
    let alice_addrs = vec![relay_a.addrs()[0].clone(), relay_b.addrs()[0].clone()];
    let mut alice = Device::of(&alice_wallet).online_on(alice_addrs).await;
    relay_a.shutdown();
    // Once she has noticed: a lookup already on its way to A is lost.
    drain(&mut alice, Duration::from_millis(500)).await;
    let sent = send_once_known(&mut alice, address(&bob_wallet), "A was down").await;
    assert!(matches!(sent, Event::Sent { via: Via::Mailbox, .. }), "{sent:?}");

    let mut bob = bob_device.online(&relay_b).await;
    let events = drain(&mut bob, Duration::from_secs(2)).await;
    let mail = received(&events);
    assert_eq!(mail.len(), 1, "expected exactly one delivery, got {events:?}");
}

#[tokio::test]
async fn a_relay_joining_late_catches_up_on_existing_records() {
    // Bob registers before relay B exists: no push will ever carry his
    // record to B, only reconciliation when B joins.
    let (dir_a, dir_b) = (tempfile::tempdir().unwrap(), tempfile::tempdir().unwrap());
    let relay_a = relay(dir_a.path(), Keypair::generate_ed25519()).await;
    let (alice_wallet, bob_wallet) = (PrivateKeySigner::random(), PrivateKeySigner::random());
    let mut bob = Device::of(&bob_wallet).online(&relay_a).await;

    let relay_b = federated(dir_b.path(), &[&relay_a]).await;
    let mut alice = Device::of(&alice_wallet).online(&relay_b).await;
    let sent = send_once_known(&mut alice, address(&bob_wallet), "found you late").await;
    assert!(matches!(sent, Event::Sent { via: Via::Direct, .. }), "{sent:?}");
    expect(&mut bob, |e| matches!(e, Event::Received { text, .. } if text == "found you late"))
        .await;
}

/// Polls `check` until it holds, or fails after `TIMEOUT`.
async fn eventually<F: std::future::Future<Output = bool>>(
    what: &str,
    mut check: impl FnMut() -> F,
) {
    let deadline = tokio::time::Instant::now() + TIMEOUT;
    while !check().await {
        assert!(tokio::time::Instant::now() < deadline, "timed out waiting for {what}");
        tokio::time::sleep(Duration::from_millis(200)).await;
    }
}

#[tokio::test]
async fn a_paid_relay_takes_mail_only_from_senders_with_credit_and_charges_for_it() {
    use alloy::node_bindings::Anvil;
    use alloy::primitives::U256;
    use outis_chain::Chain;

    let anvil = Anvil::new().try_spawn().expect("anvil (foundry) on PATH");
    let rpc = anvil.endpoint();
    let key = |i: usize| PrivateKeySigner::from(anvil.keys()[i].clone());
    let contract = Chain::deploy(&rpc, key(0)).await.unwrap().address();
    let reader = Chain::read(&rpc, contract).unwrap();
    let operator = key(1);
    let price = U256::from(1_000_000_000_000_000u64);

    let dir = tempfile::tempdir().unwrap();
    let relay = outis_relay::spawn(outis_relay::Config {
        keypair: Keypair::generate_ed25519(),
        listen: vec!["/ip4/127.0.0.1/tcp/0".parse().unwrap()],
        external: Vec::new(),
        data_dir: dir.path().to_owned(),
        peers: Vec::new(),
        chain: Some(outis_relay::ChainConfig {
            rpc: rpc.clone(),
            contract,
            key: operator.clone(),
            price,
            charge_every: Duration::from_secs(1),
        }),
        home: false,
        tls: None,
    })
    .await
    .unwrap();

    // The relay lists itself.
    eventually("the relay's listing", || async {
        reader.relays().await.unwrap().iter().any(|l| l.peer_id == relay.peer_id())
    })
    .await;

    // Anvil's third account pays; Bob is offline.
    let (alice_wallet, bob_wallet) = (key(2), PrivateKeySigner::random());
    let bob_device = Device::of(&bob_wallet);
    bob_device.online(&relay).await.shutdown();
    let mut alice = Device::of(&alice_wallet).online(&relay).await;

    // No credit: the relay will not keep it.
    alice.send(address(&bob_wallet), "on credit?");
    let refused =
        expect(&mut alice, |e| matches!(e, Event::Sent { .. } | Event::Undeliverable { .. })).await;
    assert!(matches!(refused, Event::Undeliverable { .. }), "got {refused:?}");

    // Ten messages' worth, then it does.
    Chain::signing(&rpc, contract, alice_wallet.clone())
        .unwrap()
        .deposit(operator.address(), price * U256::from(10))
        .await
        .unwrap();
    tokio::time::sleep(Duration::from_secs(3)).await; // the relay's refusal expires
    alice.send(address(&bob_wallet), "paid for");
    let sent =
        expect(&mut alice, |e| matches!(e, Event::Sent { .. } | Event::Undeliverable { .. })).await;
    assert!(matches!(sent, Event::Sent { via: Via::Mailbox, .. }), "got {sent:?}");

    // The relay charges one message within a round or two.
    eventually("the charge", || async {
        reader.quota(alice_wallet.address(), operator.address()).await.unwrap().messages
            == U256::from(9)
    })
    .await;

    let mut bob = bob_device.online(&relay).await;
    let events = drain(&mut bob, Duration::from_secs(2)).await;
    let mail = received(&events);
    assert_eq!(mail.len(), 1, "expected the paid message only, got {events:?}");
}

#[tokio::test]
async fn a_relay_offers_browsers_a_webrtc_address_that_survives_a_restart() {
    use libp2p::multiaddr::Protocol;

    let dir = tempfile::tempdir().unwrap();
    let keypair = Keypair::generate_ed25519();
    let webrtc = |relay: &Relay| -> Multiaddr {
        relay
            .addrs()
            .iter()
            .find(|a| a.iter().any(|p| matches!(p, Protocol::Certhash(_))))
            .cloned()
            .unwrap_or_else(|| panic!("no webrtc-direct address in {:?}", relay.addrs()))
    };
    let certhash = |addr: &Multiaddr| {
        addr.iter().find(|p| matches!(p, Protocol::Certhash(_))).map(|p| p.acquire()).unwrap()
    };

    let relay = relay_on(dir.path(), keypair.clone(), "/ip4/127.0.0.1/udp/0/webrtc-direct").await;
    let before = certhash(&webrtc(&relay));
    relay.shutdown();

    let relay = relay_on(dir.path(), keypair, "/ip4/127.0.0.1/udp/0/webrtc-direct").await;
    assert_eq!(certhash(&webrtc(&relay)), before, "same certificate after a restart");
}

#[tokio::test]
async fn a_relay_lists_its_webrtc_address_on_its_public_ip() {
    use alloy::node_bindings::Anvil;
    use alloy::primitives::U256;
    use libp2p::multiaddr::Protocol;
    use outis_chain::Chain;

    let anvil = Anvil::new().try_spawn().expect("anvil (foundry) on PATH");
    let rpc = anvil.endpoint();
    let key = |i: usize| PrivateKeySigner::from(anvil.keys()[i].clone());
    let contract = Chain::deploy(&rpc, key(0)).await.unwrap().address();
    let reader = Chain::read(&rpc, contract).unwrap();

    // As in production: listeners on every interface, the public IP given.
    let dir = tempfile::tempdir().unwrap();
    let relay = outis_relay::spawn(outis_relay::Config {
        keypair: Keypair::generate_ed25519(),
        listen: vec![
            "/ip4/0.0.0.0/tcp/0".parse().unwrap(),
            "/ip4/0.0.0.0/udp/0/webrtc-direct".parse().unwrap(),
        ],
        external: vec!["/ip4/203.0.113.7/tcp/4001".parse().unwrap()],
        data_dir: dir.path().to_owned(),
        peers: Vec::new(),
        chain: Some(outis_relay::ChainConfig {
            rpc,
            contract,
            key: key(1),
            price: U256::ZERO,
            charge_every: Duration::from_secs(600),
        }),
        home: false,
        tls: None,
    })
    .await
    .unwrap();

    eventually("the WebRTC address in the registry", || async {
        reader.relays().await.unwrap().iter().any(|l| {
            l.peer_id == relay.peer_id()
                && l.addrs.iter().any(|a| {
                    a.to_string().starts_with("/ip4/203.0.113.7/udp/")
                        && a.iter().any(|p| matches!(p, Protocol::Certhash(_)))
                })
        })
    })
    .await;
}

#[tokio::test]
async fn a_home_relay_lists_a_circuit_through_a_public_relay() {
    use alloy::node_bindings::Anvil;
    use alloy::primitives::U256;
    use libp2p::multiaddr::Protocol;
    use outis_chain::Chain;

    let anvil = Anvil::new().try_spawn().expect("anvil (foundry) on PATH");
    let rpc = anvil.endpoint();
    let key = |i: usize| PrivateKeySigner::from(anvil.keys()[i].clone());
    let contract = Chain::deploy(&rpc, key(0)).await.unwrap().address();
    let reader = Chain::read(&rpc, contract).unwrap();

    let public_dir = tempfile::tempdir().unwrap();
    let public = relay(public_dir.path(), Keypair::generate_ed25519()).await;
    let home_dir = tempfile::tempdir().unwrap();
    let home = outis_relay::spawn(outis_relay::Config {
        keypair: Keypair::generate_ed25519(),
        listen: vec!["/ip4/127.0.0.1/tcp/0".parse().unwrap()],
        external: Vec::new(),
        data_dir: home_dir.path().to_owned(),
        peers: vec![public.addrs()[0].clone()],
        chain: Some(outis_relay::ChainConfig {
            rpc: rpc.clone(),
            contract,
            key: key(1),
            price: U256::ZERO,
            charge_every: Duration::from_secs(600),
        }),
        home: true,
        tls: None,
    })
    .await
    .unwrap();

    // Whatever else gets confirmed, the circuit through the public relay is
    // listed: it is how the relay is reached when nothing else works.
    let is_circuit = |a: &Multiaddr| a.iter().any(|p| p == Protocol::P2pCircuit);
    eventually("the home relay's circuit in the registry", || async {
        reader
            .relays()
            .await
            .unwrap()
            .iter()
            .any(|l| l.peer_id == home.peer_id() && l.addrs.iter().any(is_circuit))
    })
    .await;
}
