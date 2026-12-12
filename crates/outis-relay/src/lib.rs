//! Outis relay.
//!
//! The always-on third party: lets two NATed peers reach each other over a
//! circuit, tells them what their public address looks like (identify +
//! AutoNAT) so DCUtR can punch a direct path, keeps a directory of inbox
//! records so senders can find a wallet's devices, and holds sealed envelopes
//! for devices that are offline.
//!
//! Relays form a network for the directory only: each meshes with every relay
//! it knows of (starting from `Config::peers`), catches up with them by
//! negentropy set reconciliation and pushes inbox records as they change, so
//! a lookup on any relay finds a device registered on another.
//!
//! Mail is not routed between relays. A sender leaves mail on its own relay,
//! which keeps it until the recipient's device comes online somewhere: the
//! device publishes a fresh inbox record, the record reaches this relay by
//! gossip, and the relay dials the device through the circuit of the relay
//! it is on and pushes the mail, deleting it once the device acks.

mod billing;
mod store;

use std::collections::{HashMap, HashSet};
use std::path::PathBuf;
use std::time::Duration;

use anyhow::{Result, bail};
use futures::StreamExt;
use libp2p::Transport as _;
use libp2p::core::transport::ListenerId;
use libp2p::identity::Keypair;
use libp2p::multiaddr::Protocol;
use libp2p::request_response::{self, OutboundRequestId, ProtocolSupport, ResponseChannel};
use libp2p::swarm::behaviour::toggle::Toggle;
use libp2p::swarm::dial_opts::DialOpts;
use libp2p::swarm::{ConnectionId, NetworkBehaviour, SwarmEvent};
use libp2p::{
    Multiaddr, PeerId, Swarm, SwarmBuilder, autonat, dcutr, identify, noise, ping, relay, tcp,
    upnp, websocket, yamux,
};
use libp2p_webrtc::tokio as webrtc;
use negentropy::Id;
use outis_core::wire::{
    FEDERATION_PROTOCOL, FederationRequest, FederationResponse, PUSH_PROTOCOL, Push, PushAck,
    RELAY_PROTOCOL, RelayRequest, RelayResponse,
};
use outis_core::{Address, Bytes, Envelope, InboxRecord};
use tokio::sync::mpsc;

use billing::{Billing, Decision};
use tokio::task::JoinHandle;
use tracing::{debug, info, warn};

pub use billing::ChainConfig;
pub use store::{Published, Store};

/// How often a relay retries the relays it is not in sync with.
const RESYNC_EVERY: Duration = Duration::from_secs(10);
/// Most relays one relay tracks. Relay addresses arrive by gossip from anyone
/// who speaks the protocol; this bounds what a liar can make it dial.
const MAX_RELAYS: usize = 256;
const MAX_ADDRS_PER_RELAY: usize = 8;
/// Most records asked for in one `Get`.
const GET_BATCH: usize = 500;
/// How often a relay retries pushing held mail to devices that were not
/// reachable. A device coming online triggers a push at once; this only
/// catches a push that failed.
const RETRY_HELD_EVERY: Duration = Duration::from_secs(60);
/// How long reachable addresses get to settle before the registry is told:
/// UPnP, AutoNAT and reservations tend to report together.
const LISTING_SETTLES: Duration = Duration::from_secs(3);
/// Most public relays a home relay takes a reservation on.
const MAX_RESERVATIONS: usize = 2;

pub struct Config {
    pub keypair: Keypair,
    pub listen: Vec<Multiaddr>,
    /// Publicly reachable addresses to announce. Empty means announce every
    /// concrete listen address — right for local use, wrong behind NAT.
    pub external: Vec<Multiaddr>,
    pub data_dir: PathBuf,
    /// Relays to join the directory network through. `/p2p/<relay>` is
    /// optional; the rest of the network is learned from them.
    pub peers: Vec<Multiaddr>,
    /// Paid mailboxes. Without it, storing mail is free.
    pub chain: Option<ChainConfig>,
    /// A relay at home, behind a router: it maps its ports by UPnP, has
    /// AutoNAT confirm what is reachable, and takes a reservation on the
    /// relays in `peers` so it can be reached through them when nothing is.
    /// It announces whatever works, and again whenever that changes.
    pub home: bool,
    /// The certificate WebSocket listeners present: `/tls/ws` listen
    /// addresses need one. Browsers on an https page can dial only those.
    pub tls: Option<websocket::tls::Config>,
}

/// A running relay. Dropping it does not stop it; call `shutdown`.
pub struct Relay {
    peer_id: PeerId,
    addrs: Vec<Multiaddr>,
    task: JoinHandle<()>,
}

impl Relay {
    pub fn peer_id(&self) -> PeerId {
        self.peer_id
    }

    /// Listen addresses including `/p2p/<relay>`, ready to hand to a peer.
    pub fn addrs(&self) -> &[Multiaddr] {
        &self.addrs
    }

    pub fn shutdown(self) {
        self.task.abort();
    }

    /// Runs until the task ends (it does not, unless it panics).
    pub async fn join(self) -> Result<()> {
        Ok(self.task.await?)
    }
}

/// Starts a relay and returns once it is listening on every `listen` address.
pub async fn spawn(config: Config) -> Result<Relay> {
    let peer_id = config.keypair.public().to_peer_id();
    let store = Store::open(&config.data_dir, peer_id)?;
    info!(records = store.record_count(), data = %config.data_dir.display(), "store open");

    let (billing_tx, mut billing_rx) = mpsc::unbounded_channel();
    let billing = config
        .chain
        .map(|chain| Billing::open(chain, &config.data_dir, billing_tx.clone()))
        .transpose()?;

    // WebRTC's DTLS goes through rustls, and the tree enables both of its
    // crypto backends, so it cannot pick one by itself: the first WebRTC
    // handshake would panic.
    let _ = rustls::crypto::aws_lc_rs::default_provider().install_default();
    let certificate = webrtc_certificate(&config.data_dir)?;
    let mut swarm = build_swarm(config.keypair, certificate, config.home, config.tls)?;
    let mut pending = HashSet::new();
    for addr in &config.listen {
        pending.insert(swarm.listen_on(addr.clone())?);
    }
    for addr in &config.external {
        swarm.add_external_address(addr.clone());
    }

    let mut node = Node {
        swarm,
        store,
        me: peer_id,
        announce_listen_addrs: config.external.is_empty() && !config.home,
        home: config.home,
        reserved: HashMap::new(),
        circuits: Vec::new(),
        listing_changed: false,
        relays: HashMap::new(),
        synced: HashSet::new(),
        bootstrap: config.peers,
        bootstrap_dials: HashMap::new(),
        pushing: HashMap::new(),
        billing,
        waiting: HashMap::new(),
        _billing_tx: billing_tx,
    };
    let mut addrs = Vec::new();
    // Until every listener has an address: one on 0.0.0.0 reports one per
    // interface, and what the registry gets must include them all.
    while !pending.is_empty() {
        match node.swarm.select_next_some().await {
            SwarmEvent::NewListenAddr { listener_id, address } => {
                pending.remove(&listener_id);
                addrs.push(address.clone().with_p2p(peer_id).expect("own peer id"));
                node.on_new_listen_addr(address);
            }
            SwarmEvent::ListenerError { error, .. } => bail!("listener failed: {error}"),
            event => node.on_event(event),
        }
    }
    info!(%peer_id, ?addrs, "relay up");

    // A home relay announces once it knows what is reachable.
    if let Some(billing) = node.billing.as_ref().filter(|_| !config.home) {
        // The registry lists where clients dial, without the id: the listing
        // carries it apart.
        let listed = node.swarm.external_addresses().map(|a| without_p2p(a.clone())).collect();
        billing.announce(peer_id, listed);
    }

    let charge_every = node.billing.as_ref().map(|b| b.charge_every);
    let task = tokio::spawn(async move {
        let mut resync = tokio::time::interval(RESYNC_EVERY);
        let mut retry = tokio::time::interval(RETRY_HELD_EVERY);
        let mut listing = tokio::time::interval(LISTING_SETTLES);
        let mut charge = charge_every.map(tokio::time::interval);
        loop {
            tokio::select! {
                event = node.swarm.select_next_some() => node.on_event(event),
                _ = resync.tick() => node.resync(),
                _ = retry.tick() => node.deliver_all_held(),
                _ = listing.tick() => node.announce_if_changed(),
                Some(event) = billing_rx.recv() => node.on_billing(event),
                _ = async { charge.as_mut().expect("guarded").tick().await }, if charge.is_some() => {
                    if let Some(billing) = node.billing.as_mut() {
                        billing.charge();
                    }
                }
            }
        }
    });
    Ok(Relay { peer_id, addrs, task })
}

use behaviour::{Behaviour, BehaviourEvent};

mod behaviour {
    // The derive matches on the events of behaviours that never emit any
    // (`Infallible`), which newer rustc reports as unreachable code. Only a
    // module-level allow reaches the code it generates.
    #![allow(unreachable_code)]

    use super::*;

    #[derive(NetworkBehaviour)]
    pub(super) struct Behaviour {
        pub(super) ping: ping::Behaviour,
        pub(super) identify: identify::Behaviour,
        pub(super) autonat: autonat::v2::server::Behaviour,
        pub(super) relay: relay::Behaviour,
        pub(super) relay_client: relay::client::Behaviour,
        pub(super) dcutr: dcutr::Behaviour,
        pub(super) upnp: Toggle<upnp::tokio::Behaviour>,
        pub(super) autonat_client: Toggle<autonat::v2::client::Behaviour>,
        pub(super) rpc: request_response::json::Behaviour<RelayRequest, RelayResponse>,
        pub(super) federation:
            request_response::json::Behaviour<FederationRequest, FederationResponse>,
        pub(super) push: request_response::json::Behaviour<Push, PushAck>,
    }
}

struct Node {
    swarm: Swarm<Behaviour>,
    store: Store,
    me: PeerId,
    announce_listen_addrs: bool,
    home: bool,
    /// Public relays this home relay holds a reservation on, or asked for.
    reserved: HashMap<ListenerId, PeerId>,
    /// The configured relays to take them from, each ending in its id.
    circuits: Vec<Multiaddr>,
    /// The reachable addresses changed since the registry was last told.
    listing_changed: bool,
    /// Every other relay known, by id, with the addresses it announced,
    /// each ending in its id. A relay behind a proxy has one address for the
    /// world and another for its neighbours; all of them are kept and tried.
    relays: HashMap<PeerId, Vec<Multiaddr>>,
    /// Relays that hold everything this one does: a sync went through and no
    /// push to them has failed since. The rest are retried every
    /// `RESYNC_EVERY`.
    synced: HashSet<PeerId>,
    /// Configured relays whose id is not known yet.
    bootstrap: Vec<Multiaddr>,
    bootstrap_dials: HashMap<ConnectionId, Multiaddr>,
    /// Held mail on its way to a device, by request.
    pushing: HashMap<OutboundRequestId, PeerId>,
    /// Paid mailboxes, when the relay runs with a chain.
    billing: Option<Billing>,
    /// Deposits waiting for their sender's quota to come back from chain.
    waiting: HashMap<Address, Vec<Waiting>>,
    /// Keeps the billing channel open when there is no billing.
    _billing_tx: mpsc::UnboundedSender<billing::Event>,
}

struct Waiting {
    from: PeerId,
    to: PeerId,
    envelope: Envelope,
    channel: ResponseChannel<RelayResponse>,
}

impl Node {
    fn on_new_listen_addr(&mut self, address: Multiaddr) {
        info!(%address, "listening");
        // A circuit through a public relay is reachable by definition.
        if self.home && address.iter().any(|p| p == Protocol::P2pCircuit) {
            self.swarm.add_external_address(address.clone());
            self.listing_changed = true;
        }
        // A relay with no confirmed external address hands out reservations
        // with no addresses in them, which clients reject outright.
        if self.announce_listen_addrs {
            self.swarm.add_external_address(address);
        } else if address.iter().any(|p| p == Protocol::WebRTCDirect) {
            // The operator gives the public IP but cannot know the
            // certificate hash: the WebRTC address is built here, on each
            // public IP announced.
            let mut ips: Vec<Protocol> = Vec::new();
            for ip in self
                .swarm
                .external_addresses()
                .filter_map(|a| a.iter().find(|p| matches!(p, Protocol::Ip4(_) | Protocol::Ip6(_))))
                .map(|p| p.acquire())
            {
                if !ips.contains(&ip) {
                    ips.push(ip);
                }
            }
            for ip in ips {
                let public: Multiaddr = std::iter::once(ip)
                    .chain(address.iter().skip_while(|p| !matches!(p, Protocol::Udp(_))))
                    .collect();
                self.swarm.add_external_address(public);
            }
        }
    }

    /// Logging rule: nothing that ties two parties together or names where
    /// someone connects from — no peer ids next to other peer ids, no
    /// addresses looked up, no remote IPs. The relay sees those to do its job;
    /// it does not write them down. Other relays are public infrastructure
    /// and may be named.
    fn on_event(&mut self, event: SwarmEvent<BehaviourEvent>) {
        match event {
            SwarmEvent::NewListenAddr { address, .. } => self.on_new_listen_addr(address),
            SwarmEvent::ConnectionEstablished { peer_id, connection_id, .. } => {
                if self.home {
                    self.reserve_more();
                }
                if let Some(addr) = self.bootstrap_dials.remove(&connection_id) {
                    self.bootstrap.retain(|a| *a != addr);
                    self.learn_relay(with_peer(addr.clone(), peer_id));
                    self.sync(peer_id);
                    self.reserve(addr, peer_id);
                }
            }
            SwarmEvent::OutgoingConnectionError { connection_id, .. } => {
                self.bootstrap_dials.remove(&connection_id);
            }
            SwarmEvent::Behaviour(BehaviourEvent::Relay(event)) => on_relay_event(event),
            SwarmEvent::ExternalAddrConfirmed { address } => {
                info!(%address, "reachable");
                self.listing_changed = true;
            }
            SwarmEvent::ExternalAddrExpired { address } => {
                info!(%address, "no longer reachable");
                self.listing_changed = true;
            }
            SwarmEvent::ListenerClosed { listener_id, addresses, .. } => {
                if let Some(relay) = self.reserved.remove(&listener_id) {
                    info!(%relay, "reservation lost");
                    for address in &addresses {
                        self.swarm.remove_external_address(address);
                    }
                    self.listing_changed = true;
                }
            }
            SwarmEvent::Behaviour(BehaviourEvent::Upnp(event)) => match event {
                upnp::Event::GatewayNotFound => info!("no UPnP gateway"),
                upnp::Event::NonRoutableGateway => info!("UPnP gateway is behind another NAT"),
                _ => {}
            },
            SwarmEvent::Behaviour(BehaviourEvent::Rpc(request_response::Event::Message {
                peer,
                message: request_response::Message::Request { request, channel, .. },
                ..
            })) => match request {
                RelayRequest::Deposit { to, envelope } if self.billing.is_some() => {
                    self.on_paid_deposit(peer, &to, envelope, channel);
                }
                request => {
                    let response = self.on_rpc(peer, request);
                    let _ = self.swarm.behaviour_mut().rpc.send_response(channel, response);
                }
            },
            SwarmEvent::Behaviour(BehaviourEvent::Rpc(
                request_response::Event::InboundFailure { error, .. },
            )) => warn!(%error, "rpc failed"),
            SwarmEvent::Behaviour(BehaviourEvent::Federation(event)) => self.on_federation(event),
            SwarmEvent::Behaviour(BehaviourEvent::Push(event)) => self.on_push(event),
            SwarmEvent::IncomingConnectionError { error, .. } => {
                debug!(%error, "incoming connection failed");
            }
            _ => {}
        }
    }

    /// A deposit on a relay that charges: the sender's wallet needs credit
    /// with this relay. The checks that need no chain come first, so junk
    /// costs no RPC call.
    fn on_paid_deposit(
        &mut self,
        from: PeerId,
        to: &str,
        envelope: Envelope,
        channel: ResponseChannel<RelayResponse>,
    ) {
        let checked = to
            .parse::<PeerId>()
            .map_err(anyhow::Error::from)
            .and_then(|to| self.store.can_deposit(&from, &to).map(|sender| (to, sender)));
        match checked {
            Ok((to, sender)) => {
                let waiting = Waiting { from, to, envelope, channel };
                self.waiting.entry(sender).or_default().push(waiting);
                self.settle(sender);
            }
            Err(error) => self.refuse(channel, error),
        }
    }

    /// Stores or refuses the deposits waiting on `sender`, if its quota is
    /// known; otherwise leaves them waiting for it.
    fn settle(&mut self, sender: Address) {
        let Some(billing) = self.billing.as_mut() else { return };
        while let Some(w) = self.waiting.get_mut(&sender).and_then(Vec::pop) {
            match billing.check(sender) {
                Decision::Wait => {
                    self.waiting.entry(sender).or_default().push(w);
                    return;
                }
                Decision::Deny(reason) => {
                    refuse(&mut self.swarm, w.channel, anyhow::anyhow!(reason))
                }
                Decision::Allow => match self.store.deposit(&w.from, &w.to, &w.envelope) {
                    Ok(id) => {
                        billing.stored(sender);
                        info!(%id, bytes = w.envelope.ciphertext.len(), "deposited");
                        let _ = self
                            .swarm
                            .behaviour_mut()
                            .rpc
                            .send_response(w.channel, RelayResponse::Ok);
                    }
                    Err(error) => refuse(&mut self.swarm, w.channel, error),
                },
            }
        }
        self.waiting.remove(&sender);
    }

    fn refuse(&mut self, channel: ResponseChannel<RelayResponse>, error: anyhow::Error) {
        refuse(&mut self.swarm, channel, error);
    }

    fn on_billing(&mut self, event: billing::Event) {
        let Some(billing) = self.billing.as_mut() else { return };
        match event {
            billing::Event::Quota(sender, quota) => {
                billing.on_quota(sender, &quota);
                if quota.is_err() {
                    for w in self.waiting.remove(&sender).unwrap_or_default() {
                        self.refuse(
                            w.channel,
                            anyhow::anyhow!("could not check credit, try again"),
                        );
                    }
                } else {
                    self.settle(sender);
                }
            }
            billing::Event::Charged(sender, n, result) => billing.on_charged(sender, n, result),
        }
    }

    fn on_rpc(&mut self, peer: PeerId, request: RelayRequest) -> RelayResponse {
        let result = match request {
            RelayRequest::Publish(record) => self.store.publish(record.clone()).map(|published| {
                info!(?published, "inbox record published");
                if published != Published::Unchanged {
                    let device = record.delegation.peer_id().ok();
                    self.push(vec![record], None);
                    if let Some(device) = device {
                        self.deliver_held(device);
                    }
                }
                RelayResponse::Ok
            }),
            RelayRequest::Lookup(address) => {
                let records = self.store.lookup(address);
                info!(devices = records.len(), "lookup");
                Ok(RelayResponse::Records(records))
            }
            RelayRequest::Deposit { to, envelope } => {
                to.parse::<PeerId>().map_err(anyhow::Error::from).and_then(|to| {
                    let id = self.store.deposit(&peer, &to, &envelope)?;
                    info!(%id, bytes = envelope.ciphertext.len(), "deposited");
                    Ok(RelayResponse::Ok)
                })
            }
            RelayRequest::Fetch => self.store.fetch(&peer).map(|mail| {
                info!(count = mail.len(), "fetch");
                RelayResponse::Mail(mail)
            }),
            RelayRequest::Ack(ids) => self.store.ack(&peer, &ids).map(|removed| {
                info!(removed, "acked");
                RelayResponse::Ok
            }),
        };
        result.unwrap_or_else(|error| {
            warn!(%error, "rpc refused");
            RelayResponse::Error(error.to_string())
        })
    }

    fn on_federation(
        &mut self,
        event: request_response::Event<FederationRequest, FederationResponse>,
    ) {
        use request_response::{Event as Rr, Message};
        match event {
            Rr::Message { peer, message: Message::Request { request, channel, .. }, .. } => {
                let response = self.on_federation_request(peer, request);
                let _ = self.swarm.behaviour_mut().federation.send_response(channel, response);
            }
            Rr::Message { peer, message: Message::Response { response, .. }, .. } => match response
            {
                FederationResponse::Reconcile { relays, reply } => {
                    self.learn_relays(peer, relays);
                    self.reconcile_step(peer, &reply);
                }
                FederationResponse::Records(records) => self.merge_records(peer, records),
                FederationResponse::Ok => {}
                FederationResponse::Error(error) => {
                    warn!(relay = %peer, %error, "relay refused to reconcile");
                    self.synced.remove(&peer);
                }
            },
            // It missed whatever this was; the next resync catches it up.
            Rr::OutboundFailure { peer, error, .. } => {
                debug!(relay = %peer, %error, "relay unreachable");
                self.synced.remove(&peer);
            }
            Rr::InboundFailure { error, .. } => debug!(%error, "federation request failed"),
            Rr::ResponseSent { .. } => {}
        }
    }

    fn on_federation_request(
        &mut self,
        peer: PeerId,
        request: FederationRequest,
    ) -> FederationResponse {
        match request {
            // The other relay drives the reconciliation, and sends what it
            // finds this one lacks; this side only answers.
            FederationRequest::Reconcile { relays, query } => {
                self.learn_relays(peer, relays);
                match self.store.reconcile_answer(&query) {
                    Ok(reply) => {
                        self.synced.insert(peer);
                        FederationResponse::Reconcile {
                            relays: self.known_relays(),
                            reply: reply.into(),
                        }
                    }
                    Err(error) => FederationResponse::Error(error.to_string()),
                }
            }
            FederationRequest::Get(ids) => {
                let ids: Vec<Id> = ids.iter().filter_map(|id| Id::from_slice(id).ok()).collect();
                match self.store.by_ids(&ids) {
                    Ok(records) => FederationResponse::Records(records),
                    Err(error) => FederationResponse::Error(error.to_string()),
                }
            }
            FederationRequest::Records(records) => {
                self.merge_records(peer, records);
                FederationResponse::Ok
            }
        }
    }

    /// Starts catching `relay` and this relay up with each other.
    fn sync(&mut self, relay: PeerId) {
        match self.store.reconcile_start() {
            Ok(query) => self.send_reconcile(relay, query),
            Err(error) => warn!(%error, "cannot start reconciliation"),
        }
    }

    fn send_reconcile(&mut self, relay: PeerId, query: Vec<u8>) {
        let request =
            FederationRequest::Reconcile { relays: self.known_relays(), query: query.into() };
        self.swarm.behaviour_mut().federation.send_request(&relay, request);
    }

    /// One round's result: send `relay` what only this side has, ask for
    /// what only it has, and go another round until nothing differs.
    fn reconcile_step(&mut self, relay: PeerId, reply: &[u8]) {
        let step = match self.store.reconcile_step(reply) {
            Ok(step) => step,
            Err(error) => {
                warn!(relay = %relay, %error, "reconciliation failed");
                self.synced.remove(&relay);
                return;
            }
        };
        if !step.have.is_empty() {
            match self.store.by_ids(&step.have) {
                Ok(records) => {
                    let request = FederationRequest::Records(records);
                    self.swarm.behaviour_mut().federation.send_request(&relay, request);
                }
                Err(error) => warn!(%error, "cannot read records to send"),
            }
        }
        for chunk in step.need.chunks(GET_BATCH) {
            let ids = chunk.iter().map(|id| Bytes::copy_from_slice(id.as_slice())).collect();
            self.swarm.behaviour_mut().federation.send_request(&relay, FederationRequest::Get(ids));
        }
        match step.next {
            Some(query) => self.send_reconcile(relay, query),
            None => {
                info!(relay = %relay, sent = step.have.len(), fetched = step.need.len(), "in sync with relay");
                self.synced.insert(relay);
            }
        }
    }

    /// This relay and every relay it knows of, each address ending in the
    /// relay's id.
    fn known_relays(&self) -> Vec<String> {
        let own = self.swarm.external_addresses().map(|a| with_peer(a.clone(), self.me));
        own.map(|a| a.to_string())
            .chain(self.relays.values().flatten().map(ToString::to_string))
            .collect()
    }

    /// Takes in relay addresses another relay announced, and starts syncing
    /// with any relay not known before.
    fn learn_relays(&mut self, from: PeerId, relays: Vec<String>) {
        for addr in relays {
            match addr.parse::<Multiaddr>() {
                Ok(addr) => {
                    // `from` is being reconciled with already.
                    if let Some(new) = self.learn_relay(addr)
                        && new != from
                    {
                        self.sync(new);
                    }
                }
                Err(error) => debug!(%error, "ignoring a malformed relay address"),
            }
        }
    }

    /// Keeps what is new and passes it on to every relay but the one it came
    /// from. Records are self-authenticating, so a relay checks each one
    /// rather than trusting the relay that sent it.
    fn merge_records(&mut self, from: PeerId, records: Vec<InboxRecord>) {
        let fresh: Vec<InboxRecord> = records
            .into_iter()
            .filter(|record| match self.store.publish(record.clone()) {
                Ok(published) => published != Published::Unchanged,
                Err(error) => {
                    debug!(%error, "ignoring a gossiped record");
                    false
                }
            })
            .collect();
        if !fresh.is_empty() {
            info!(count = fresh.len(), "records learned from another relay");
            let devices: Vec<PeerId> =
                fresh.iter().filter_map(|r| r.delegation.peer_id().ok()).collect();
            self.push(fresh, Some(from));
            for device in devices {
                self.deliver_held(device);
            }
        }
    }

    /// Sends changed records to every known relay, dialling as needed.
    fn push(&mut self, records: Vec<InboxRecord>, except: Option<PeerId>) {
        let targets: Vec<PeerId> =
            self.relays.keys().copied().filter(|r| Some(*r) != except).collect();
        for relay in targets {
            let request = FederationRequest::Records(records.clone());
            self.swarm.behaviour_mut().federation.send_request(&relay, request);
        }
    }

    /// Adds a relay address; returns the relay's id if the relay was not
    /// known.
    fn learn_relay(&mut self, addr: Multiaddr) -> Option<PeerId> {
        let Some(Protocol::P2p(id)) = addr.iter().last() else { return None };
        if id == self.me {
            return None;
        }
        let new = !self.relays.contains_key(&id);
        if new && self.relays.len() >= MAX_RELAYS {
            return None;
        }
        let addrs = self.relays.entry(id).or_default();
        if addrs.contains(&addr) || addrs.len() >= MAX_ADDRS_PER_RELAY {
            return None;
        }
        info!(relay = %id, %addr, "learned relay address");
        addrs.push(addr.clone());
        self.swarm.add_peer_address(id, addr);
        new.then_some(id)
    }

    /// Catches up every relay that is behind, and keeps trying the
    /// configured ones not reached yet.
    fn resync(&mut self) {
        let behind: Vec<PeerId> =
            self.relays.keys().copied().filter(|r| !self.synced.contains(r)).collect();
        for relay in behind {
            self.sync(relay);
        }
        let pending: HashSet<&Multiaddr> = self.bootstrap_dials.values().collect();
        let unreached: Vec<Multiaddr> =
            self.bootstrap.iter().filter(|a| !pending.contains(a)).cloned().collect();
        for addr in unreached {
            if let Some(id) = self.learn_relay(addr.clone()) {
                self.bootstrap.retain(|a| *a != addr);
                self.sync(id);
                self.reserve(addr, id);
                continue;
            }
            let opts = DialOpts::unknown_peer_id().address(addr.clone()).build();
            self.bootstrap_dials.insert(opts.connection_id(), addr);
            if let Err(error) = self.swarm.dial(opts) {
                debug!(%error, "cannot dial relay");
            }
        }
        self.reserve_more();
    }

    /// Remembers a configured relay to hold a reservation on, at home.
    fn reserve(&mut self, addr: Multiaddr, relay: PeerId) {
        let addr = with_peer(addr, relay);
        if self.home && !self.circuits.contains(&addr) {
            self.circuits.push(addr);
            self.reserve_more();
        }
    }

    /// Asks for reservations until `MAX_RESERVATIONS` relays hold one, so a
    /// home relay stays reachable when no direct address works.
    fn reserve_more(&mut self) {
        for addr in self.circuits.clone() {
            if self.reserved.len() >= MAX_RESERVATIONS {
                return;
            }
            let Some(Protocol::P2p(relay)) = addr.iter().last() else { continue };
            // The relay client dials on its own and gives up if a dial is
            // already under way, so ask only over a live connection.
            if !self.swarm.is_connected(&relay) || self.reserved.values().any(|r| *r == relay) {
                continue;
            }
            match self.swarm.listen_on(addr.clone().with(Protocol::P2pCircuit)) {
                Ok(id) => {
                    self.reserved.insert(id, relay);
                }
                Err(error) => warn!(%error, %relay, "cannot ask for a reservation"),
            }
        }
    }

    /// Tells the registry where this relay is reachable now, if that changed.
    fn announce_if_changed(&mut self) {
        if !std::mem::take(&mut self.listing_changed) {
            return;
        }
        let Some(billing) = &self.billing else { return };
        let addrs: Vec<Multiaddr> =
            self.swarm.external_addresses().map(|a| without_p2p(a.clone())).collect();
        if !addrs.is_empty() {
            billing.announce(self.me, addrs);
        }
    }
    /// Pushes mail held here to `device` if it is reachable now: through the
    /// circuit of each relay its record names. A device that keeps a mailbox
    /// on this relay fetches it itself.
    fn deliver_held(&mut self, device: PeerId) {
        if self.pushing.values().any(|d| *d == device) || !self.store.has_mail(&device) {
            return;
        }
        let Some(record) = self.store.record(&device) else { return };
        if record.names_relay(&self.me) {
            return;
        }
        for relay in record.relays().unwrap_or_default() {
            let Some(Protocol::P2p(id)) = relay.iter().last() else { continue };
            // The relay's addresses as relays know them first: the one in the
            // record may only work from outside, a proxy's public name.
            let known = self.relays.get(&id).cloned().unwrap_or_default();
            for addr in known.into_iter().chain([relay]) {
                let circuit = addr.with(Protocol::P2pCircuit).with(Protocol::P2p(device));
                self.swarm.add_peer_address(device, circuit);
            }
        }
        match self.store.fetch(&device) {
            Ok(mail) if !mail.is_empty() => {
                let request = self.swarm.behaviour_mut().push.send_request(&device, Push { mail });
                self.pushing.insert(request, device);
            }
            Ok(_) => {}
            Err(error) => warn!(%error, "cannot read held mail"),
        }
    }

    fn deliver_all_held(&mut self) {
        match self.store.pending() {
            Ok(devices) => devices.into_iter().for_each(|device| self.deliver_held(device)),
            Err(error) => warn!(%error, "cannot list held mail"),
        }
    }

    fn on_push(&mut self, event: request_response::Event<Push, PushAck>) {
        use request_response::{Event as Rr, Message};
        match event {
            Rr::Message { message: Message::Response { request_id, response }, .. } => {
                let Some(device) = self.pushing.remove(&request_id) else { return };
                match self.store.ack(&device, &response.ids) {
                    Ok(removed) => info!(removed, "held mail pushed"),
                    Err(error) => warn!(%error, "bad push ack"),
                }
                // The next batch, if any.
                self.deliver_held(device);
            }
            // Not reachable yet; its next record, or the retry, tries again.
            Rr::OutboundFailure { request_id, error, .. } => {
                self.pushing.remove(&request_id);
                debug!(%error, "push failed");
            }
            _ => {}
        }
    }
}

/// `addr` with `/p2p/<peer>` appended unless it already ends in one.
fn refuse(
    swarm: &mut Swarm<Behaviour>,
    channel: ResponseChannel<RelayResponse>,
    error: anyhow::Error,
) {
    warn!(%error, "rpc refused");
    let _ =
        swarm.behaviour_mut().rpc.send_response(channel, RelayResponse::Error(error.to_string()));
}

/// The certificate behind `/webrtc-direct`, kept in the data dir: its hash
/// is part of every WebRTC address the relay hands out, so it must outlive
/// restarts.
fn webrtc_certificate(data_dir: &std::path::Path) -> Result<webrtc::Certificate> {
    let path = data_dir.join("webrtc.pem");
    match std::fs::read_to_string(&path) {
        Ok(pem) => Ok(webrtc::Certificate::from_pem(&pem)?),
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => {
            let certificate = webrtc::Certificate::generate(&mut rand::rng())?;
            std::fs::write(&path, certificate.serialize_pem())?;
            Ok(certificate)
        }
        Err(e) => Err(e.into()),
    }
}

fn without_p2p(mut addr: Multiaddr) -> Multiaddr {
    if let Some(Protocol::P2p(_)) = addr.iter().last() {
        addr.pop();
    }
    addr
}

fn with_peer(addr: Multiaddr, peer: PeerId) -> Multiaddr {
    match addr.iter().last() {
        Some(Protocol::P2p(_)) => addr,
        _ => addr.with(Protocol::P2p(peer)),
    }
}

fn on_relay_event(event: relay::Event) {
    match event {
        relay::Event::ReservationReqAccepted { renewed, .. } => {
            info!(renewed, "reservation accepted")
        }
        relay::Event::ReservationTimedOut { .. } => info!("reservation expired"),
        relay::Event::CircuitReqAccepted { .. } => info!("circuit opened"),
        relay::Event::CircuitClosed { error, .. } => info!(?error, "circuit closed"),
        _ => {}
    }
}

/// TCP, QUIC, WebRTC-direct and WebSocket. WebSocket is what browsers dial
/// (`/tls/ws` from an https page, with `tls`), and what an HTTP reverse
/// proxy (the local stack's Traefik) can route by host.
fn build_swarm(
    keypair: Keypair,
    certificate: webrtc::Certificate,
    home: bool,
    tls: Option<websocket::tls::Config>,
) -> Result<Swarm<Behaviour>> {
    Ok(SwarmBuilder::with_existing_identity(keypair)
        .with_tokio()
        .with_tcp(tcp::Config::default(), noise::Config::new, yamux::Config::default)?
        .with_quic()
        // No domain or CA, the certificate's hash rides in the address. What
        // the browser engine dialled before it moved to js-libp2p, whose
        // streams webrtc-rs accepts only every few seconds.
        .with_other_transport(|keypair| webrtc::Transport::new(keypair.clone(), certificate))?
        // By hand rather than `.with_websocket()`, which is a client transport
        // with no way to give it a server certificate.
        .with_other_transport(|keypair| {
            let mut ws = websocket::Config::new(tcp::tokio::Transport::new(tcp::Config::default()));
            if let Some(tls) = tls {
                ws.set_tls_config(tls);
            }
            Ok::<_, Box<dyn std::error::Error + Send + Sync>>(
                ws.upgrade(libp2p::core::upgrade::Version::V1Lazy)
                    .authenticate(noise::Config::new(keypair)?)
                    .multiplex(yamux::Config::default()),
            )
        })?
        .with_dns()?
        // To push held mail to a device through the relay it is on.
        .with_relay_client(noise::Config::new, yamux::Config::default)?
        .with_behaviour(|keypair, relay_client| Behaviour {
            relay_client,
            dcutr: dcutr::Behaviour::new(keypair.public().to_peer_id()),
            upnp: home.then(upnp::tokio::Behaviour::default).into(),
            autonat_client: home.then(autonat::v2::client::Behaviour::default).into(),
            ping: ping::Behaviour::default(),
            identify: identify::Behaviour::new(
                identify::Config::new("/outis/0.1.0".into(), keypair.public())
                    .with_hide_listen_addrs(true),
            ),
            autonat: autonat::v2::server::Behaviour::default(),
            relay: relay::Behaviour::new(
                keypair.public().to_peer_id(),
                relay::Config {
                    // Limits copied from microgamma's production relay. The
                    // libp2p defaults (2 min, 128 KiB, 16 circuits) tear down
                    // exactly the long-lived circuits a messenger depends on.
                    max_reservations: 1500,
                    max_circuits: 1500,
                    max_circuit_duration: Duration::from_secs(12 * 60 * 60),
                    max_circuit_bytes: 0,
                    ..Default::default()
                },
            ),
            rpc: request_response::json::Behaviour::new(
                [(RELAY_PROTOCOL, ProtocolSupport::Inbound)],
                request_response::Config::default(),
            ),
            federation: request_response::json::Behaviour::new(
                [(FEDERATION_PROTOCOL, ProtocolSupport::Full)],
                request_response::Config::default(),
            ),
            push: request_response::json::Behaviour::new(
                [(PUSH_PROTOCOL, ProtocolSupport::Outbound)],
                request_response::Config::default(),
            ),
        })?
        .with_swarm_config(|c| c.with_idle_connection_timeout(Duration::from_secs(60)))
        .build())
}
