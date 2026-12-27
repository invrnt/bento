//! Pairing cryptography (architecture/telegram-first.md
//! § Pairing Protocol, pairing-relay-contract § Inner protocol).
//!
//! Every session method produces or consumes a complete relay binary frame `type u8 || payload`:
//!
//! ```txt
//! 0x01 || SPAKE2 message            SPAKE2_A (host) / SPAKE2_B (guest), idA=b"bento-host", idB=b"bento-guest"
//! 0x02 || HMAC-SHA256(K, label)     label = b"host-confirm" (host) | b"guest-confirm" (guest), 33 bytes total
//! 0x03 || AES-256-GCM(dir_key, nonce = 4 zero bytes || u64 BE counter, canonical JSON), no AAD
//! dir_key = HKDF-SHA256(K, salt=None, info="bento/v1/pairing/h2g" | "bento/v1/pairing/g2h")
//! SAS     = 4 x 6 bits of HKDF-SHA256(K, salt=None, info="bento/v1/pairing/sas", length=3) over SAS_EMOJIS
//! ```
//!
//! Counters are implicit: they start at 0 per direction, are never sent, and advance by one per frame,
//! so replayed, reordered, dropped or reflected frames fail authentication. Any failure poisons the
//! session; callers must abort and burn the code.
//!
//! SPAKE2 is the Ed25519 group earlier Bento versions used (python-spake2 0.9), through the `spake2` crate 0.4 (same
//! M/N constants, password hashing `HKDF(salt=b"", info=b"SPAKE2 pw")` and transcript
//! `SHA256(H(pw)||H(idA)||H(idB)||X||Y||K)`). The only randomness is the 64-byte scalar entropy: python-spake2 reads it
//! big-endian, curve25519-dalek little-endian, so [`SpakeEntropy`] reverses it and an injected `random_bytes`
//! reproduces those messages exactly.

use parking_lot::Mutex;
use serde_json::{Map, Value};
use sha2::{Digest, Sha256};
use spake2::{Ed25519Group, Identity, Password, Spake2};
use x25519_dalek::{PublicKey, StaticSecret};
use zeroize::Zeroizing;

use bento_domain::errors::DomainError;
use bento_domain::pairing::PairingRole;
use bento_domain::vault::canonical_json;
use bento_ports::security::{
    FallbackPairingKeysPort, FallbackTranscript, PairingCryptoFactoryPort, PairingCryptoSessionPort,
};

use crate::security::primitives::{
    KEY_BYTES, NONCE_BYTES, RandomBytes, TAG_BYTES, aes_gcm_decrypt, aes_gcm_encrypt, b64url_encode, bytes_eq,
    hkdf_sha256, hmac_sha256, integrity_error, os_random, validation_failed,
};

pub const HOST_ID: &[u8] = b"bento-host";
pub const GUEST_ID: &[u8] = b"bento-guest";
pub const FRAME_SPAKE2: u8 = 0x01;
pub const FRAME_CONFIRMATION: u8 = 0x02;
pub const FRAME_MESSAGE: u8 = 0x03;
/// Relay limit per binary frame (pairing-relay-contract § Frames).
pub const MAX_FRAME_BYTES: usize = 64 * 1024;
/// Largest sealed keyring a fallback grant may carry.
pub const MAX_FALLBACK_GRANT_BYTES: usize = MAX_FRAME_BYTES;

/// Fixed SAS alphabet: 64 distinct single-code-point emoji with default emoji presentation
/// (no variation selectors, people, skin tones or flags). Index order is part of the protocol.
pub const SAS_EMOJIS: [&str; 64] = [
    "\u{1f436}", // 0  dog face
    "\u{1f431}", // 1  cat face
    "\u{1f981}", // 2  lion
    "\u{1f434}", // 3  horse face
    "\u{1f984}", // 4  unicorn
    "\u{1f437}", // 5  pig face
    "\u{1f418}", // 6  elephant
    "\u{1f430}", // 7  rabbit face
    "\u{1f43c}", // 8  panda
    "\u{1f413}", // 9  rooster
    "\u{1f427}", // 10 penguin
    "\u{1f422}", // 11 turtle
    "\u{1f41f}", // 12 fish
    "\u{1f419}", // 13 octopus
    "\u{1f98b}", // 14 butterfly
    "\u{1f337}", // 15 tulip
    "\u{1f333}", // 16 deciduous tree
    "\u{1f335}", // 17 cactus
    "\u{1f344}", // 18 mushroom
    "\u{1f30d}", // 19 globe
    "\u{1f319}", // 20 crescent moon
    "\u{1f308}", // 21 rainbow
    "\u{1f525}", // 22 fire
    "\u{1f34c}", // 23 banana
    "\u{1f34e}", // 24 red apple
    "\u{1f353}", // 25 strawberry
    "\u{1f33d}", // 26 ear of corn
    "\u{1f355}", // 27 pizza
    "\u{1f382}", // 28 birthday cake
    "\u{1f369}", // 29 doughnut
    "\u{1f41d}", // 30 honeybee
    "\u{1f916}", // 31 robot
    "\u{1f3a9}", // 32 top hat
    "\u{1f453}", // 33 glasses
    "\u{1f527}", // 34 wrench
    "\u{1f33b}", // 35 sunflower
    "\u{1f438}", // 36 frog
    "\u{1f302}", // 37 closed umbrella
    "\u{231b}",  // 38 hourglass
    "\u{23f0}",  // 39 alarm clock
    "\u{1f381}", // 40 gift
    "\u{1f4a1}", // 41 light bulb
    "\u{1f4d5}", // 42 closed book
    "\u{1f347}", // 43 grapes
    "\u{1f4ce}", // 44 paperclip
    "\u{2b50}",  // 45 star
    "\u{1f512}", // 46 lock
    "\u{1f511}", // 47 key
    "\u{1f528}", // 48 hammer
    "\u{1f4de}", // 49 telephone receiver
    "\u{26f5}",  // 50 sailboat
    "\u{1f682}", // 51 locomotive
    "\u{1f6b2}", // 52 bicycle
    "\u{1f697}", // 53 automobile
    "\u{1f680}", // 54 rocket
    "\u{1f3c6}", // 55 trophy
    "\u{26bd}",  // 56 soccer ball
    "\u{1f3b8}", // 57 guitar
    "\u{1f3ba}", // 58 trumpet
    "\u{1f514}", // 59 bell
    "\u{2693}",  // 60 anchor
    "\u{1f3a7}", // 61 headphone
    "\u{1f4c1}", // 62 file folder
    "\u{1f4cc}", // 63 pushpin
];

const SAS_INFO: &[u8] = b"bento/v1/pairing/sas";
const FALLBACK_SAS_INFO: &[u8] = b"bento/v1/pairing/fallback-sas";
const FALLBACK_GRANT_INFO: &[u8] = b"bento/v1/pairing/fallback-grant";
const FALLBACK_NUMBER_INFO: &[u8] = b"bento/v1/pairing/fallback-number";
const NUMBER_INFO: &[u8] = b"bento/v1/pairing/number";
const COMMIT_PREFIX: &[u8] = b"bento/v1/pair-commit";
const COUNTER_LIMIT: u128 = 1 << 64;

/// Four SAS emoji.
pub type Sas = (String, String, String, String);

fn confirm_label(role: PairingRole) -> &'static [u8] {
    match role {
        PairingRole::Host => b"host-confirm",
        PairingRole::Guest => b"guest-confirm",
    }
}

fn direction_info(role: PairingRole) -> &'static [u8] {
    match role {
        PairingRole::Host => b"bento/v1/pairing/h2g",
        PairingRole::Guest => b"bento/v1/pairing/g2h",
    }
}

fn peer_role(role: PairingRole) -> PairingRole {
    match role {
        PairingRole::Host => PairingRole::Guest,
        PairingRole::Guest => PairingRole::Host,
    }
}

/// Map 24 bits (big-endian) to four emoji, most significant 6 bits first.
pub fn sas_from_bits(bits: &[u8]) -> Result<Sas, DomainError> {
    if bits.len() != 3 {
        return Err(validation_failed("SAS input must be 3 bytes"));
    }
    let value = u32::from(bits[0]) << 16 | u32::from(bits[1]) << 8 | u32::from(bits[2]);
    let emoji = |shift: u32| SAS_EMOJIS[((value >> shift) & 63) as usize].to_owned();
    Ok((emoji(18), emoji(12), emoji(6), emoji(0)))
}

/// `10 + (big-endian u64 mod 90)`: a two-digit number; the modulo bias over 2^64 is negligible.
pub fn sas_number_from_bits(bits: &[u8]) -> u8 {
    let mut word = [0u8; 8];
    for (slot, byte) in word.iter_mut().zip(bits) {
        *slot = *byte;
    }
    10 + (u64::from_be_bytes(word) % 90) as u8
}

/// `random_bytes` as the `rand_core` 0.6 RNG the `spake2` crate takes. The scalar is drawn with one 64-byte
/// `fill_bytes`; python-spake2 (earlier Bento versions) reads `entropy_f(64)` big-endian and dalek little-endian, hence
/// the reversal.
struct SpakeEntropy(RandomBytes);

impl rand_core_06::RngCore for SpakeEntropy {
    fn next_u32(&mut self) -> u32 {
        let mut bytes = [0u8; 4];
        self.fill_bytes(&mut bytes);
        u32::from_le_bytes(bytes)
    }

    fn next_u64(&mut self) -> u64 {
        let mut bytes = [0u8; 8];
        self.fill_bytes(&mut bytes);
        u64::from_le_bytes(bytes)
    }

    fn fill_bytes(&mut self, dest: &mut [u8]) {
        let mut bytes = (self.0)(dest.len());
        bytes.reverse();
        dest.copy_from_slice(&bytes);
    }

    fn try_fill_bytes(&mut self, dest: &mut [u8]) -> Result<(), rand_core_06::Error> {
        self.fill_bytes(dest);
        Ok(())
    }
}

impl rand_core_06::CryptoRng for SpakeEntropy {}

/// Reject peer SPAKE2 elements earlier Bento versions (python-spake2) would not decode: non-canonical `y` (>= p) and
/// the small-order points (identity, order 2, 4, 8). Mixed-order points need curve arithmetic; they pass here but
/// cannot match an honest peer's key, so they fail at confirmation instead of at `finish`.
fn plausible_element(element: &[u8]) -> bool {
    const P: [u8; 32] = {
        let mut p = [0xffu8; 32];
        p[0] = 0xed;
        p[31] = 0x7f;
        p
    };
    const SMALL_ORDER: [[u8; 32]; 5] = [
        [
            1, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0,
        ],
        [
            0xec, 0xff, 0xff, 0xff, 0xff, 0xff, 0xff, 0xff, 0xff, 0xff, 0xff, 0xff, 0xff, 0xff, 0xff, 0xff, 0xff, 0xff,
            0xff, 0xff, 0xff, 0xff, 0xff, 0xff, 0xff, 0xff, 0xff, 0xff, 0xff, 0xff, 0xff, 0x7f,
        ],
        [0; 32],
        [
            0x26, 0xe8, 0x95, 0x8f, 0xc2, 0xb2, 0x27, 0xb0, 0x45, 0xc3, 0xf4, 0x89, 0xf2, 0xef, 0x98, 0xf0, 0xd5, 0xdf,
            0xac, 0x05, 0xd3, 0xc6, 0x33, 0x39, 0xb1, 0x38, 0x02, 0x88, 0x6d, 0x53, 0xfc, 0x05,
        ],
        [
            0xc7, 0x17, 0x6a, 0x70, 0x3d, 0x4d, 0xd8, 0x4f, 0xba, 0x3c, 0x0b, 0x76, 0x0d, 0x10, 0x67, 0x0f, 0x2a, 0x20,
            0x53, 0xfa, 0x2c, 0x39, 0xcc, 0xc6, 0x4e, 0xc7, 0xfd, 0x77, 0x92, 0xac, 0x03, 0x7a,
        ],
    ];
    if element.len() != 32 {
        return true; // the spake2 crate reports the wrong length itself
    }
    let mut y = [0u8; 32];
    y.copy_from_slice(element);
    y[31] &= 0x7f;
    // Little-endian comparison y < p.
    let canonical = y
        .iter()
        .rev()
        .zip(P.iter().rev())
        .find(|(a, b)| a != b)
        .is_some_and(|(a, b)| a < b);
    canonical && !SMALL_ORDER.contains(&y)
}

#[derive(Default)]
struct SessionState {
    spake: Option<Spake2<Ed25519Group>>,
    own_element: Vec<u8>,
    started: bool,
    failed: bool,
    peer_confirmed: bool,
    own_confirmation: Vec<u8>,
    peer_confirmation: Vec<u8>,
    sas_bits: Vec<u8>,
    number_bits: Vec<u8>,
    send: Option<Zeroizing<Vec<u8>>>,
    receive: Option<Zeroizing<Vec<u8>>>,
    send_counter: u128,
    receive_counter: u128,
}

impl SessionState {
    fn state(&self) -> &'static str {
        if self.failed {
            "failed"
        } else if self.peer_confirmed {
            "confirmed"
        } else if self.send.is_some() {
            "keyed"
        } else if self.started {
            "started"
        } else {
            "new"
        }
    }

    /// Poison the session and return the `IntegrityError` to raise.
    fn fail(&mut self, what: &str) -> DomainError {
        self.failed = true;
        self.spake = None;
        self.send = None;
        self.receive = None;
        self.own_confirmation.clear();
        self.peer_confirmation.clear();
        self.sas_bits.clear();
        self.number_bits.clear();
        integrity_error(what)
    }

    fn ensure_alive(&self) -> Result<(), DomainError> {
        if self.failed {
            Err(integrity_error("pairing"))
        } else {
            Ok(())
        }
    }

    fn ensure_keys(&self) -> Result<(), DomainError> {
        self.ensure_alive()?;
        if self.send.is_none() {
            return Err(validation_failed("Pairing handshake is not finished"));
        }
        Ok(())
    }

    fn ensure_confirmed(&self) -> Result<(), DomainError> {
        self.ensure_keys()?;
        if !self.peer_confirmed {
            return Err(validation_failed("Pairing peer is not confirmed"));
        }
        Ok(())
    }
}

/// One side of a relay pairing (`PairingCryptoSessionPort`). Single use; state behind a lock.
pub struct PairingCryptoSession {
    role: PairingRole,
    password: Zeroizing<Vec<u8>>,
    random: RandomBytes,
    state: Mutex<SessionState>,
}

impl std::fmt::Debug for PairingCryptoSession {
    fn fmt(&self, formatter: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(
            formatter,
            "PairingCryptoSession(role={}, state={})",
            self.role.as_str(),
            self.state.lock().state()
        )
    }
}

impl PairingCryptoSession {
    pub fn new(role: PairingRole, password: &[u8], random_bytes: Option<RandomBytes>) -> Result<Self, DomainError> {
        if password.is_empty() {
            return Err(validation_failed("Pairing password is required"));
        }
        Ok(Self {
            role,
            password: Zeroizing::new(password.to_vec()),
            random: random_bytes.unwrap_or_else(os_random),
            state: Mutex::new(SessionState::default()),
        })
    }

    pub fn start(&self) -> Result<Vec<u8>, DomainError> {
        let mut state = self.state.lock();
        state.ensure_alive()?;
        if state.started {
            return Err(validation_failed("Pairing handshake was already started"));
        }
        state.started = true;
        let password = Password::new(self.password.as_slice());
        let (host, guest) = (Identity::new(HOST_ID), Identity::new(GUEST_ID));
        let entropy = SpakeEntropy(self.random.clone());
        let (spake, message) = match self.role {
            PairingRole::Host => Spake2::<Ed25519Group>::start_a_with_rng(&password, &host, &guest, entropy),
            PairingRole::Guest => Spake2::<Ed25519Group>::start_b_with_rng(&password, &host, &guest, entropy),
        };
        state.spake = Some(spake);
        state.own_element = message[1..].to_vec();
        let mut frame = Vec::with_capacity(1 + message.len());
        frame.push(FRAME_SPAKE2);
        frame.extend_from_slice(&message);
        Ok(frame)
    }

    pub fn finish(&self, peer_message: &[u8]) -> Result<(), DomainError> {
        let mut state = self.state.lock();
        state.ensure_alive()?;
        if !state.started || state.spake.is_none() {
            return Err(validation_failed("Pairing handshake is not in progress"));
        }
        let spake = state.spake.take().expect("checked above");
        if peer_message.len() < 2 || peer_message[0] != FRAME_SPAKE2 {
            return Err(state.fail("pairing"));
        }
        let message = &peer_message[1..];
        let element = &message[1..];
        if !plausible_element(element) || (element.len() == 32 && bytes_eq(element, &state.own_element)) {
            return Err(state.fail("pairing"));
        }
        let shared = match spake.finish(message) {
            Ok(shared) => Zeroizing::new(shared),
            Err(_) => return Err(state.fail("pairing")),
        };
        let peer = peer_role(self.role);
        state.own_confirmation = hmac_sha256(&shared, confirm_label(self.role));
        state.peer_confirmation = hmac_sha256(&shared, confirm_label(peer));
        state.send = Some(Zeroizing::new(hkdf_sha256(
            &shared,
            None,
            direction_info(self.role),
            KEY_BYTES,
        )));
        state.receive = Some(Zeroizing::new(hkdf_sha256(
            &shared,
            None,
            direction_info(peer),
            KEY_BYTES,
        )));
        state.sas_bits = hkdf_sha256(&shared, None, SAS_INFO, 3);
        state.number_bits = hkdf_sha256(&shared, None, NUMBER_INFO, 8);
        Ok(())
    }

    pub fn confirmation(&self) -> Result<Vec<u8>, DomainError> {
        let state = self.state.lock();
        state.ensure_keys()?;
        Ok([&[FRAME_CONFIRMATION][..], &state.own_confirmation].concat())
    }

    /// Fails with `IntegrityError` when the peer used a different code.
    pub fn verify_peer_confirmation(&self, confirmation: &[u8]) -> Result<(), DomainError> {
        let mut state = self.state.lock();
        state.ensure_keys()?;
        if confirmation.len() != 1 + state.peer_confirmation.len() || confirmation[0] != FRAME_CONFIRMATION {
            return Err(state.fail("pairing_confirmation"));
        }
        if !bytes_eq(&confirmation[1..], &state.peer_confirmation) {
            return Err(state.fail("pairing_confirmation"));
        }
        state.peer_confirmed = true;
        Ok(())
    }

    pub fn sas(&self) -> Result<Sas, DomainError> {
        let state = self.state.lock();
        state.ensure_keys()?;
        sas_from_bits(&state.sas_bits)
    }

    /// Two-digit confirmation number (10–99) from the same key as the SAS: `HKDF(K, info="bento/v1/pairing/number")`.
    pub fn sas_number(&self) -> Result<u8, DomainError> {
        let state = self.state.lock();
        state.ensure_keys()?;
        Ok(sas_number_from_bits(&state.number_bits))
    }

    pub fn encrypt_message(&self, payload: &Map<String, Value>) -> Result<Vec<u8>, DomainError> {
        let mut state = self.state.lock();
        state.ensure_confirmed()?;
        let encoded = canonical_json(&Value::Object(payload.clone()));
        if 1 + encoded.len() + TAG_BYTES > MAX_FRAME_BYTES {
            return Err(validation_failed("Pairing message is too large"));
        }
        if state.send_counter >= COUNTER_LIMIT {
            return Err(state.fail("pairing_frame"));
        }
        let nonce = counter_nonce(state.send_counter);
        state.send_counter += 1;
        let key = state.send.clone().expect("keyed session");
        let sealed = aes_gcm_encrypt(&key, &nonce, &encoded, b"")?;
        Ok([&[FRAME_MESSAGE][..], &sealed].concat())
    }

    pub fn decrypt_message(&self, frame: &[u8]) -> Result<Map<String, Value>, DomainError> {
        let mut state = self.state.lock();
        state.ensure_confirmed()?;
        if frame.len() < 1 + TAG_BYTES || frame.len() > MAX_FRAME_BYTES || frame[0] != FRAME_MESSAGE {
            return Err(state.fail("pairing_frame"));
        }
        if state.receive_counter >= COUNTER_LIMIT {
            return Err(state.fail("pairing_frame"));
        }
        let nonce = counter_nonce(state.receive_counter);
        let key = state.receive.clone().expect("keyed session");
        let Some(plaintext) = aes_gcm_decrypt(&key, &nonce, &frame[1..], b"") else {
            return Err(state.fail("pairing_frame"));
        };
        state.receive_counter += 1;
        match serde_json::from_slice::<Value>(&plaintext) {
            Ok(Value::Object(message)) => Ok(message),
            _ => Err(state.fail("pairing_frame")),
        }
    }
}

fn counter_nonce(counter: u128) -> [u8; NONCE_BYTES] {
    let mut nonce = [0u8; NONCE_BYTES];
    nonce[4..].copy_from_slice(&(counter as u64).to_be_bytes());
    nonce
}

impl PairingCryptoSessionPort for PairingCryptoSession {
    fn start(&self) -> Result<Vec<u8>, DomainError> {
        PairingCryptoSession::start(self)
    }
    fn finish(&self, peer_message: &[u8]) -> Result<(), DomainError> {
        PairingCryptoSession::finish(self, peer_message)
    }
    fn confirmation(&self) -> Result<Vec<u8>, DomainError> {
        PairingCryptoSession::confirmation(self)
    }
    fn verify_peer_confirmation(&self, confirmation: &[u8]) -> Result<(), DomainError> {
        PairingCryptoSession::verify_peer_confirmation(self, confirmation)
    }
    fn sas(&self) -> Result<Sas, DomainError> {
        PairingCryptoSession::sas(self)
    }
    fn sas_number(&self) -> Result<u8, DomainError> {
        PairingCryptoSession::sas_number(self)
    }
    fn encrypt_message(&self, payload: &Map<String, Value>) -> Result<Vec<u8>, DomainError> {
        PairingCryptoSession::encrypt_message(self, payload)
    }
    fn decrypt_message(&self, frame: &[u8]) -> Result<Map<String, Value>, DomainError> {
        PairingCryptoSession::decrypt_message(self, frame)
    }
}

/// `b64url(SHA-256("bento/v1/pair-commit" || eph_guest_pub || device_public_key || request_id_utf8))`.
pub fn pairing_commitment(eph_pub: &[u8], device_public_key: &[u8], request_id: &str) -> Result<String, DomainError> {
    if eph_pub.len() != KEY_BYTES || device_public_key.len() != KEY_BYTES {
        return Err(validation_failed("Pairing keys must be 32 bytes"));
    }
    if request_id.is_empty() {
        return Err(validation_failed("Pairing request id is required"));
    }
    let mut hasher = Sha256::new();
    hasher.update(COMMIT_PREFIX);
    hasher.update(eph_pub);
    hasher.update(device_public_key);
    hasher.update(request_id.as_bytes());
    Ok(b64url_encode(&hasher.finalize()))
}

/// Host side: constant-time check that a revealed guest ephemeral key matches its earlier commitment.
pub fn verify_commitment(commitment: &str, eph_pub: &[u8], device_public_key: &[u8], request_id: &str) -> bool {
    if !commitment.is_ascii() {
        return false;
    }
    match pairing_commitment(eph_pub, device_public_key, request_id) {
        Ok(expected) => bytes_eq(expected.as_bytes(), commitment.as_bytes()),
        Err(_) => false,
    }
}

/// Ephemeral X25519 key for Sync-channel pairing (`FallbackPairingKeysPort`), commit-then-reveal.
///
/// ```txt
/// commitment = b64url(SHA-256("bento/v1/pair-commit" || eph_guest_pub || guest_device_public_key || request_id))
/// salt       = SHA-256(request_id || guest_device_public_key || eph_guest_pub || eph_host_pub)
/// SAS        = 4 x 6 bits of HKDF-SHA256(X25519(own, peer), salt, info="bento/v1/pairing/fallback-sas", length=3)
/// number     = 10 + (big-endian u64 of HKDF-SHA256(X25519(own, peer), salt, info="bento/v1/pairing/fallback-number",
///              length=8) mod 90)
/// grant_key  = HKDF-SHA256(X25519(own, peer), salt, info="bento/v1/pairing/fallback-grant", length=32)
/// grant      = nonce 12B || AES-256-GCM(grant_key, nonce, sealed_keyring, aad=request_id)
/// ```
///
/// `request_id` is UTF-8 encoded. The guest publishes only `commitment(...)` until it has seen the
/// host's ephemeral key; the host must check `verify_commitment` on the reveal before showing a SAS.
/// The grant key comes from the same exchange as the SAS, so only the host whose emojis the user
/// compared can produce a grant the guest accepts.
pub struct FallbackPairingKeys {
    random: RandomBytes,
    private: StaticSecret,
    public: [u8; 32],
}

impl std::fmt::Debug for FallbackPairingKeys {
    fn fmt(&self, formatter: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        formatter.write_str("FallbackPairingKeys()")
    }
}

impl FallbackPairingKeys {
    pub fn new(random_bytes: Option<RandomBytes>) -> Self {
        let random = random_bytes.unwrap_or_else(os_random);
        let mut seed = Zeroizing::new([0u8; 32]);
        seed.copy_from_slice(&random(KEY_BYTES));
        let private = StaticSecret::from(*seed);
        let public = PublicKey::from(&private).to_bytes();
        Self {
            random,
            private,
            public,
        }
    }

    pub fn public_key(&self) -> Vec<u8> {
        self.public.to_vec()
    }

    pub fn commitment(&self, device_public_key: &[u8], request_id: &str) -> Result<String, DomainError> {
        pairing_commitment(&self.public, device_public_key, request_id)
    }

    pub fn sas_with(&self, peer_public_key: &[u8], transcript: &FallbackTranscript) -> Result<Sas, DomainError> {
        let (shared, salt) = self.transcript(peer_public_key, transcript)?;
        sas_from_bits(&hkdf_sha256(&shared, Some(&salt), FALLBACK_SAS_INFO, 3))
    }

    /// Two-digit confirmation number (10..=99); same transcript checks as `sas_with`.
    pub fn sas_number_with(&self, peer_public_key: &[u8], transcript: &FallbackTranscript) -> Result<u8, DomainError> {
        let (shared, salt) = self.transcript(peer_public_key, transcript)?;
        Ok(sas_number_from_bits(&hkdf_sha256(
            &shared,
            Some(&salt),
            FALLBACK_NUMBER_INFO,
            8,
        )))
    }

    /// 32-byte key authenticating the fallback grant; same transcript checks as `sas_with`.
    pub fn grant_key_with(
        &self,
        peer_public_key: &[u8],
        transcript: &FallbackTranscript,
    ) -> Result<Vec<u8>, DomainError> {
        let (shared, salt) = self.transcript(peer_public_key, transcript)?;
        Ok(hkdf_sha256(&shared, Some(&salt), FALLBACK_GRANT_INFO, KEY_BYTES))
    }

    /// Host side: `nonce || AES-256-GCM(grant_key, nonce, sealed_keyring, aad=request_id)`.
    pub fn seal_grant(
        &self,
        peer_public_key: &[u8],
        sealed_keyring: &[u8],
        transcript: &FallbackTranscript,
    ) -> Result<Vec<u8>, DomainError> {
        if sealed_keyring.is_empty() || sealed_keyring.len() > MAX_FALLBACK_GRANT_BYTES {
            return Err(validation_failed("Sealed keyring size is out of range"));
        }
        let key = Zeroizing::new(self.grant_key_with(peer_public_key, transcript)?);
        let nonce = (self.random)(NONCE_BYTES);
        let sealed = aes_gcm_encrypt(&key, &nonce, sealed_keyring, transcript.request_id.as_bytes())?;
        Ok([nonce, sealed].concat())
    }

    /// Guest side: the sealed keyring inside a grant. Fails with `IntegrityError` for anything else.
    pub fn open_grant(
        &self,
        peer_public_key: &[u8],
        grant: &[u8],
        transcript: &FallbackTranscript,
    ) -> Result<Vec<u8>, DomainError> {
        if grant.len() < NONCE_BYTES + TAG_BYTES + 1 || grant.len() > NONCE_BYTES + MAX_FALLBACK_GRANT_BYTES + TAG_BYTES
        {
            return Err(integrity_error("pairing_grant"));
        }
        let key = Zeroizing::new(self.grant_key_with(peer_public_key, transcript)?);
        aes_gcm_decrypt(
            &key,
            &grant[..NONCE_BYTES],
            &grant[NONCE_BYTES..],
            transcript.request_id.as_bytes(),
        )
        .ok_or_else(|| integrity_error("pairing_grant"))
    }

    /// Checked X25519 shared secret and transcript salt; `IntegrityError` on inconsistent inputs.
    fn transcript(
        &self,
        peer_public_key: &[u8],
        transcript: &FallbackTranscript,
    ) -> Result<(Zeroizing<Vec<u8>>, Vec<u8>), DomainError> {
        let device = transcript.guest_device_public_key.as_slice();
        let guest_eph = transcript.guest_ephemeral_public_key.as_slice();
        let host_eph = transcript.host_ephemeral_public_key.as_slice();
        if [peer_public_key, device, guest_eph, host_eph]
            .iter()
            .any(|key| key.len() != KEY_BYTES)
        {
            return Err(integrity_error("pairing"));
        }
        if transcript.request_id.is_empty() || bytes_eq(guest_eph, host_eph) {
            return Err(integrity_error("pairing"));
        }
        let own_is_guest = bytes_eq(&self.public, guest_eph) && bytes_eq(peer_public_key, host_eph);
        let own_is_host = bytes_eq(&self.public, host_eph) && bytes_eq(peer_public_key, guest_eph);
        if !(own_is_guest || own_is_host) {
            return Err(integrity_error("pairing"));
        }
        let peer: [u8; 32] = peer_public_key.try_into().expect("checked length");
        let shared = self.private.diffie_hellman(&PublicKey::from(peer));
        if !shared.was_contributory() {
            return Err(integrity_error("pairing"));
        }
        let mut hasher = Sha256::new();
        hasher.update(transcript.request_id.as_bytes());
        hasher.update(device);
        hasher.update(guest_eph);
        hasher.update(host_eph);
        Ok((Zeroizing::new(shared.as_bytes().to_vec()), hasher.finalize().to_vec()))
    }
}

impl FallbackPairingKeysPort for FallbackPairingKeys {
    fn public_key(&self) -> Vec<u8> {
        FallbackPairingKeys::public_key(self)
    }

    /// The port is infallible: invalid inputs give `""`, which no
    /// `verify_commitment` accepts.
    fn commitment(&self, device_public_key: &[u8], request_id: &str) -> String {
        FallbackPairingKeys::commitment(self, device_public_key, request_id).unwrap_or_default()
    }

    fn sas_with(&self, peer_public_key: &[u8], transcript: &FallbackTranscript) -> Result<Sas, DomainError> {
        FallbackPairingKeys::sas_with(self, peer_public_key, transcript)
    }

    fn sas_number_with(&self, peer_public_key: &[u8], transcript: &FallbackTranscript) -> Result<u8, DomainError> {
        FallbackPairingKeys::sas_number_with(self, peer_public_key, transcript)
    }

    fn grant_key_with(&self, peer_public_key: &[u8], transcript: &FallbackTranscript) -> Result<Vec<u8>, DomainError> {
        FallbackPairingKeys::grant_key_with(self, peer_public_key, transcript)
    }

    fn seal_grant(
        &self,
        peer_public_key: &[u8],
        sealed_keyring: &[u8],
        transcript: &FallbackTranscript,
    ) -> Result<Vec<u8>, DomainError> {
        FallbackPairingKeys::seal_grant(self, peer_public_key, sealed_keyring, transcript)
    }

    fn open_grant(
        &self,
        peer_public_key: &[u8],
        grant: &[u8],
        transcript: &FallbackTranscript,
    ) -> Result<Vec<u8>, DomainError> {
        FallbackPairingKeys::open_grant(self, peer_public_key, grant, transcript)
    }
}

/// `PairingCryptoFactoryPort`. `random_bytes` is injectable only for known-answer tests.
#[derive(Clone)]
pub struct PairingCryptoFactory {
    random: RandomBytes,
}

impl std::fmt::Debug for PairingCryptoFactory {
    fn fmt(&self, formatter: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        formatter.write_str("PairingCryptoFactory()")
    }
}

impl Default for PairingCryptoFactory {
    fn default() -> Self {
        Self::new(None)
    }
}

impl PairingCryptoFactory {
    pub fn new(random_bytes: Option<RandomBytes>) -> Self {
        Self {
            random: random_bytes.unwrap_or_else(os_random),
        }
    }

    pub fn host_session(&self, password: &[u8]) -> Result<PairingCryptoSession, DomainError> {
        PairingCryptoSession::new(PairingRole::Host, password, Some(self.random.clone()))
    }

    pub fn guest_session(&self, password: &[u8]) -> Result<PairingCryptoSession, DomainError> {
        PairingCryptoSession::new(PairingRole::Guest, password, Some(self.random.clone()))
    }

    pub fn fallback_keys(&self) -> FallbackPairingKeys {
        FallbackPairingKeys::new(Some(self.random.clone()))
    }
}

/// A session that failed construction (empty password): every call fails.
struct RejectedSession;

impl PairingCryptoSessionPort for RejectedSession {
    fn start(&self) -> Result<Vec<u8>, DomainError> {
        Err(validation_failed("Pairing password is required"))
    }
    fn finish(&self, _peer_message: &[u8]) -> Result<(), DomainError> {
        Err(validation_failed("Pairing password is required"))
    }
    fn confirmation(&self) -> Result<Vec<u8>, DomainError> {
        Err(validation_failed("Pairing password is required"))
    }
    fn verify_peer_confirmation(&self, _confirmation: &[u8]) -> Result<(), DomainError> {
        Err(validation_failed("Pairing password is required"))
    }
    fn sas(&self) -> Result<Sas, DomainError> {
        Err(validation_failed("Pairing password is required"))
    }
    fn encrypt_message(&self, _payload: &Map<String, Value>) -> Result<Vec<u8>, DomainError> {
        Err(validation_failed("Pairing password is required"))
    }
    fn decrypt_message(&self, _frame: &[u8]) -> Result<Map<String, Value>, DomainError> {
        Err(validation_failed("Pairing password is required"))
    }
}

impl PairingCryptoFactoryPort for PairingCryptoFactory {
    /// The port is infallible; an empty password yields a session whose every call fails `validation_failed`.
    fn host_session(&self, password: &[u8]) -> Box<dyn PairingCryptoSessionPort> {
        match PairingCryptoFactory::host_session(self, password) {
            Ok(session) => Box::new(session),
            Err(_) => Box::new(RejectedSession),
        }
    }

    fn guest_session(&self, password: &[u8]) -> Box<dyn PairingCryptoSessionPort> {
        match PairingCryptoFactory::guest_session(self, password) {
            Ok(session) => Box::new(session),
            Err(_) => Box::new(RejectedSession),
        }
    }

    fn fallback_keys(&self) -> Box<dyn FallbackPairingKeysPort> {
        Box::new(PairingCryptoFactory::fallback_keys(self))
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::security::test_support::{deterministic_random, flip_bit, load, unhex};
    use serde_json::json;

    const PASSWORD: &[u8] = b"MXR9T4WA";

    fn factory() -> PairingCryptoFactory {
        PairingCryptoFactory::default()
    }

    fn object(value: Value) -> Map<String, Value> {
        value.as_object().unwrap().clone()
    }

    fn handshake(host_password: &[u8], guest_password: &[u8]) -> (PairingCryptoSession, PairingCryptoSession) {
        let host = factory().host_session(host_password).unwrap();
        let guest = factory().guest_session(guest_password).unwrap();
        let (host_hello, guest_hello) = (host.start().unwrap(), guest.start().unwrap());
        host.finish(&guest_hello).unwrap();
        guest.finish(&host_hello).unwrap();
        (host, guest)
    }

    fn confirmed() -> (PairingCryptoSession, PairingCryptoSession) {
        let (host, guest) = handshake(PASSWORD, PASSWORD);
        guest.verify_peer_confirmation(&host.confirmation().unwrap()).unwrap();
        host.verify_peer_confirmation(&guest.confirmation().unwrap()).unwrap();
        (host, guest)
    }

    fn transcript(guest_eph: &[u8], host_eph: &[u8], request_id: &str, device: &[u8]) -> FallbackTranscript {
        FallbackTranscript {
            request_id: request_id.to_owned(),
            guest_device_public_key: device.to_vec(),
            guest_ephemeral_public_key: guest_eph.to_vec(),
            host_ephemeral_public_key: host_eph.to_vec(),
        }
    }

    #[test]
    fn spake2_exchange_matches_reference_vectors() {
        let vectors = load("pairing_crypto.json");
        assert_eq!(vectors["host_id"].as_str().unwrap().as_bytes(), HOST_ID);
        assert_eq!(vectors["guest_id"].as_str().unwrap().as_bytes(), GUEST_ID);
        let case = &vectors["exchange"];
        let seed = |key: &str| Some(deterministic_random(case[key].as_str().unwrap().as_bytes()));
        let host = PairingCryptoSession::new(
            PairingRole::Host,
            case["host_password"].as_str().unwrap().as_bytes(),
            seed("host_seed"),
        )
        .unwrap();
        let guest = PairingCryptoSession::new(
            PairingRole::Guest,
            case["guest_password"].as_str().unwrap().as_bytes(),
            seed("guest_seed"),
        )
        .unwrap();
        let (host_hello, guest_hello) = (host.start().unwrap(), guest.start().unwrap());
        assert_eq!(hex::encode(&host_hello), case["host_hello"].as_str().unwrap());
        assert_eq!(hex::encode(&guest_hello), case["guest_hello"].as_str().unwrap());
        host.finish(&guest_hello).unwrap();
        guest.finish(&host_hello).unwrap();
        assert_eq!(
            hex::encode(host.confirmation().unwrap()),
            case["host_confirmation"].as_str().unwrap()
        );
        assert_eq!(
            hex::encode(guest.confirmation().unwrap()),
            case["guest_confirmation"].as_str().unwrap()
        );
        let sas = host.sas().unwrap();
        assert_eq!(json!([&sas.0, &sas.1, &sas.2, &sas.3]), case["host_sas"]);
        assert_eq!(guest.sas().unwrap(), sas);
        guest.verify_peer_confirmation(&host.confirmation().unwrap()).unwrap();
        host.verify_peer_confirmation(&guest.confirmation().unwrap()).unwrap();
        for frame in case["g2h"].as_array().unwrap() {
            let message = object(frame["message"].clone());
            assert_eq!(
                canonical_json(&frame["message"]),
                frame["canonical"].as_str().unwrap().as_bytes()
            );
            assert_eq!(
                hex::encode(guest.encrypt_message(&message).unwrap()),
                frame["frame"].as_str().unwrap()
            );
        }
        for frame in case["g2h"].as_array().unwrap() {
            assert_eq!(
                Value::Object(host.decrypt_message(&unhex(&frame["frame"])).unwrap()),
                frame["message"]
            );
        }
        for frame in case["h2g"].as_array().unwrap() {
            let message = object(frame["message"].clone());
            assert_eq!(
                hex::encode(host.encrypt_message(&message).unwrap()),
                frame["frame"].as_str().unwrap()
            );
            assert_eq!(
                Value::Object(guest.decrypt_message(&unhex(&frame["frame"])).unwrap()),
                frame["message"]
            );
        }
        let key = unhex(&case["host_key"]);
        assert_eq!(
            hex::encode(hkdf_sha256(&key, None, SAS_INFO, 3)),
            case["sas_bits"].as_str().unwrap()
        );
        assert_eq!(
            hex::encode(hkdf_sha256(&key, None, b"bento/v1/pairing/h2g", 32)),
            case["direction_keys"]["h2g"].as_str().unwrap()
        );
    }

    #[test]
    fn spake2_mismatch_matches_reference_vectors() {
        let vectors = load("pairing_crypto.json");
        let case = &vectors["mismatch"];
        let seed = |key: &str| Some(deterministic_random(case[key].as_str().unwrap().as_bytes()));
        let host = PairingCryptoSession::new(
            PairingRole::Host,
            case["host_password"].as_str().unwrap().as_bytes(),
            seed("host_seed"),
        )
        .unwrap();
        let guest = PairingCryptoSession::new(
            PairingRole::Guest,
            case["guest_password"].as_str().unwrap().as_bytes(),
            seed("guest_seed"),
        )
        .unwrap();
        let (host_hello, guest_hello) = (host.start().unwrap(), guest.start().unwrap());
        assert_eq!(hex::encode(&host_hello), case["host_hello"].as_str().unwrap());
        assert_eq!(hex::encode(&guest_hello), case["guest_hello"].as_str().unwrap());
        host.finish(&guest_hello).unwrap();
        guest.finish(&host_hello).unwrap();
        assert_eq!(
            hex::encode(host.confirmation().unwrap()),
            case["host_confirmation"].as_str().unwrap()
        );
        assert_eq!(
            hex::encode(guest.confirmation().unwrap()),
            case["guest_confirmation"].as_str().unwrap()
        );
        assert!(guest.verify_peer_confirmation(&host.confirmation().unwrap()).is_err());
    }

    #[test]
    fn bad_spake2_frames_match_reference_vectors() {
        let vectors = load("pairing_crypto.json");
        for case in vectors["bad_spake2_frames"].as_array().unwrap() {
            let session = factory().guest_session(PASSWORD).unwrap();
            session.start().unwrap();
            let error = session.finish(&unhex(&case["frame"])).unwrap_err();
            assert_eq!(error.code, case["error"].as_str().unwrap());
            assert_eq!(error.details["what"], case["what"]);
            assert_eq!(session.confirmation().unwrap_err().code, "integrity_failed");
        }
    }

    #[test]
    fn sas_and_commitments_match_reference_vectors() {
        let vectors = load("pairing_crypto.json");
        let emojis: Vec<&str> = vectors["sas_emojis"]
            .as_array()
            .unwrap()
            .iter()
            .map(|v| v.as_str().unwrap())
            .collect();
        assert_eq!(emojis, SAS_EMOJIS.to_vec());
        for case in vectors["sas_from_bits"].as_array().unwrap() {
            let sas = sas_from_bits(&unhex(&case["bits"])).unwrap();
            assert_eq!(json!([&sas.0, &sas.1, &sas.2, &sas.3]), case["sas"]);
        }
        for case in vectors["commitments"].as_array().unwrap() {
            let (eph, device) = (unhex(&case["eph_pub"]), unhex(&case["device_public_key"]));
            let request_id = case["request_id"].as_str().unwrap();
            let commitment = pairing_commitment(&eph, &device, request_id).unwrap();
            assert_eq!(commitment, case["commitment"].as_str().unwrap());
            assert!(verify_commitment(&commitment, &eph, &device, request_id));
        }

        let fallback = &vectors["fallback"];
        let factory = PairingCryptoFactory::new(Some(deterministic_random(
            fallback["seed"].as_str().unwrap().as_bytes(),
        )));
        let (first, second) = (factory.fallback_keys(), factory.fallback_keys());
        let publics = fallback["public_keys"].as_array().unwrap();
        assert_eq!(hex::encode(first.public_key()), publics[0].as_str().unwrap());
        assert_eq!(hex::encode(second.public_key()), publics[1].as_str().unwrap());
        let device = unhex(&fallback["guest_device_public_key"]);
        let request_id = fallback["request_id"].as_str().unwrap();
        let t = transcript(&first.public_key(), &second.public_key(), request_id, &device);
        assert_eq!(
            first.commitment(&device, request_id).unwrap(),
            fallback["commitment"].as_str().unwrap()
        );
        let sas = first.sas_with(&second.public_key(), &t).unwrap();
        assert_eq!(json!([&sas.0, &sas.1, &sas.2, &sas.3]), fallback["sas"]);
        assert_eq!(second.sas_with(&first.public_key(), &t).unwrap(), sas);
        assert_eq!(
            hex::encode(first.grant_key_with(&second.public_key(), &t).unwrap()),
            fallback["grant_key"].as_str().unwrap()
        );
        let grant = second
            .seal_grant(&first.public_key(), &unhex(&fallback["sealed_keyring"]), &t)
            .unwrap();
        assert_eq!(hex::encode(&grant), fallback["grant"].as_str().unwrap());
        assert_eq!(
            first.open_grant(&second.public_key(), &grant, &t).unwrap(),
            unhex(&fallback["sealed_keyring"])
        );
    }

    #[test]
    fn same_code_yields_same_sas_and_confirmations() {
        let (host, guest) = handshake(PASSWORD, PASSWORD);
        assert_eq!(host.sas().unwrap(), guest.sas().unwrap());
        let (host_confirmation, guest_confirmation) = (host.confirmation().unwrap(), guest.confirmation().unwrap());
        assert_eq!(host_confirmation[0], 0x02);
        assert_eq!(host_confirmation.len(), 33);
        assert_ne!(host_confirmation, guest_confirmation);
        guest.verify_peer_confirmation(&host_confirmation).unwrap();
        host.verify_peer_confirmation(&guest_confirmation).unwrap();
    }

    #[test]
    fn frames_carry_type_bytes() {
        let host = factory().host_session(PASSWORD).unwrap();
        let guest = factory().guest_session(PASSWORD).unwrap();
        let (host_hello, guest_hello) = (host.start().unwrap(), guest.start().unwrap());
        assert_eq!((host_hello[0], guest_hello[0]), (0x01, 0x01));
        assert_eq!(host_hello.len(), 1 + 33);
        host.finish(&guest_hello).unwrap();
        guest.finish(&host_hello).unwrap();
        guest.verify_peer_confirmation(&host.confirmation().unwrap()).unwrap();
        host.verify_peer_confirmation(&guest.confirmation().unwrap()).unwrap();
        let frame = guest.encrypt_message(&object(json!({"type": "join_request"}))).unwrap();
        assert_eq!(frame[0], 0x03);
        assert_eq!(
            host.decrypt_message(&frame).unwrap(),
            object(json!({"type": "join_request"}))
        );
    }

    #[test]
    fn different_code_fails_confirmation_on_both_sides() {
        let (host, guest) = handshake(PASSWORD, b"MXR9T4WB");
        let (host_confirmation, guest_confirmation) = (host.confirmation().unwrap(), guest.confirmation().unwrap());
        assert_eq!(
            guest.verify_peer_confirmation(&host_confirmation).unwrap_err().code,
            "integrity_failed"
        );
        assert_eq!(
            host.verify_peer_confirmation(&guest_confirmation).unwrap_err().code,
            "integrity_failed"
        );
        assert_eq!(host.sas().unwrap_err().code, "integrity_failed");
        assert_eq!(guest.encrypt_message(&Map::new()).unwrap_err().code, "integrity_failed");
    }

    #[test]
    fn reflected_and_tampered_confirmations_are_rejected() {
        let (host, _guest) = handshake(PASSWORD, PASSWORD);
        assert!(host.verify_peer_confirmation(&host.confirmation().unwrap()).is_err());
        let (host, guest) = handshake(PASSWORD, PASSWORD);
        let confirmation = host.confirmation().unwrap();
        for bit in [0, 9, 100, 263] {
            let (_host, fresh_guest) = handshake(PASSWORD, PASSWORD);
            assert!(
                fresh_guest
                    .verify_peer_confirmation(&flip_bit(&confirmation, bit))
                    .is_err()
            );
        }
        assert!(guest.verify_peer_confirmation(&confirmation[..32]).is_err());
    }

    #[test]
    fn messages_round_trip_and_replays_reorders_reflections_fail() {
        let (host, guest) = confirmed();
        let messages: Vec<_> = (0..5)
            .map(|n| object(json!({"type": "join_request", "device_name": "Portátil · Linux", "n": n})))
            .collect();
        let frames: Vec<_> = messages
            .iter()
            .map(|message| guest.encrypt_message(message).unwrap())
            .collect();
        assert_eq!(
            frames.iter().collect::<std::collections::HashSet<_>>().len(),
            frames.len()
        );
        for (frame, message) in frames.iter().zip(&messages) {
            assert_eq!(&host.decrypt_message(frame).unwrap(), message);
        }
        assert!(host.decrypt_message(&frames[0]).is_err());
        assert!(
            host.decrypt_message(&guest.encrypt_message(&Map::new()).unwrap())
                .is_err()
        );
        assert!(host.encrypt_message(&Map::new()).is_err());
        assert!(format!("{host:?}").contains("failed"));

        let (host, guest) = confirmed();
        let first = guest.encrypt_message(&object(json!({"n": 1}))).unwrap();
        let second = guest.encrypt_message(&object(json!({"n": 2}))).unwrap();
        assert!(host.decrypt_message(&second).is_err());
        assert!(host.decrypt_message(&first).is_err());

        let (host, _guest) = confirmed();
        let own = host.encrypt_message(&object(json!({"type": "vault_grant"}))).unwrap();
        assert!(host.decrypt_message(&own).is_err());
        for bit in (0..own.len() * 8).step_by(7) {
            let (fresh_host, fresh_guest) = confirmed();
            let frame = fresh_host
                .encrypt_message(&object(json!({"type": "vault_grant"})))
                .unwrap();
            assert_eq!(
                fresh_guest.decrypt_message(&flip_bit(&frame, bit)).unwrap_err().code,
                "integrity_failed"
            );
        }
        let (_host, fresh_guest) = confirmed();
        assert!(fresh_guest.decrypt_message(&[&[3u8][..], &[0u8; 10]].concat()).is_err());
    }

    #[test]
    fn oversized_message_is_rejected_before_counter_advances() {
        let (host, guest) = confirmed();
        let too_big = object(json!({"blob": "x".repeat(MAX_FRAME_BYTES)}));
        assert_eq!(host.encrypt_message(&too_big).unwrap_err().code, "validation_failed");
        let largest = object(json!({"blob": "x".repeat(MAX_FRAME_BYTES - 17 - r#"{"blob":""}"#.len())}));
        let frame = host.encrypt_message(&largest).unwrap();
        assert_eq!(frame.len(), MAX_FRAME_BYTES);
        assert_eq!(guest.decrypt_message(&frame).unwrap(), largest);
    }

    #[test]
    fn state_machine_misuse_is_rejected() {
        let session = factory().host_session(PASSWORD).unwrap();
        let mut frame = vec![1u8];
        frame.extend_from_slice(&[0u8; 33]);
        assert_eq!(session.finish(&frame).unwrap_err().code, "validation_failed");
        assert_eq!(session.confirmation().unwrap_err().code, "validation_failed");
        assert_eq!(session.sas().unwrap_err().code, "validation_failed");
        session.start().unwrap();
        assert_eq!(session.start().unwrap_err().code, "validation_failed");
        assert_eq!(
            session.encrypt_message(&Map::new()).unwrap_err().code,
            "validation_failed"
        );
        let guest = factory().guest_session(PASSWORD).unwrap();
        session.finish(&guest.start().unwrap()).unwrap();
        assert_eq!(
            session.encrypt_message(&Map::new()).unwrap_err().code,
            "validation_failed"
        );
        assert_eq!(
            session
                .decrypt_message(&[&[3u8][..], &[0u8; 17]].concat())
                .unwrap_err()
                .code,
            "validation_failed"
        );
        assert_eq!(
            session.finish(&guest.start().unwrap_or_default()).unwrap_err().code,
            "validation_failed"
        );
        assert!(factory().host_session(b"").is_err());
        assert!(PairingCryptoFactoryPort::host_session(&factory(), b"").start().is_err());
    }

    #[test]
    fn same_side_message_is_rejected() {
        let first = factory().host_session(PASSWORD).unwrap();
        let second = factory().host_session(PASSWORD).unwrap();
        first.start().unwrap();
        assert_eq!(
            first.finish(&second.start().unwrap()).unwrap_err().code,
            "integrity_failed"
        );
    }

    #[test]
    fn sas_emoji_list_is_fixed_distinct_and_safe() {
        let distinct: std::collections::HashSet<_> = SAS_EMOJIS.iter().collect();
        assert_eq!(distinct.len(), 64);
        for emoji in SAS_EMOJIS {
            let mut chars = emoji.chars();
            let code_point = chars.next().unwrap() as u32;
            assert!(chars.next().is_none(), "{emoji}");
            assert_ne!(code_point, 0xFE0F);
            assert!(!(0x1F1E6..=0x1F1FF).contains(&code_point));
            assert!(!(0x1F3FB..=0x1F3FF).contains(&code_point));
        }
        let all = |index: usize| {
            (
                SAS_EMOJIS[index].to_owned(),
                SAS_EMOJIS[index].to_owned(),
                SAS_EMOJIS[index].to_owned(),
                SAS_EMOJIS[index].to_owned(),
            )
        };
        assert_eq!(sas_from_bits(&[0, 0, 0]).unwrap(), all(0));
        assert_eq!(sas_from_bits(&[0xff, 0xff, 0xff]).unwrap(), all(63));
        let mixed = sas_from_bits(&[0b0000_0100, 0b0010_0000, 0b1100_0100]).unwrap();
        assert_eq!(
            mixed,
            (
                SAS_EMOJIS[1].into(),
                SAS_EMOJIS[2].into(),
                SAS_EMOJIS[3].into(),
                SAS_EMOJIS[4].into()
            )
        );
        assert!(sas_from_bits(&[0]).is_err());
    }

    const GUEST_DEVICE_KEY: [u8; 32] = {
        let mut key = [0u8; 32];
        let mut index = 0;
        while index < 32 {
            key[index] = index as u8 + 1;
            index += 1;
        }
        key
    };
    const REQUEST_ID: &str = "req_7f3a";

    #[test]
    fn fallback_commit_then_reveal_flow_agrees_on_sas() {
        let (guest, host) = (factory().fallback_keys(), factory().fallback_keys());
        let commitment = guest.commitment(&GUEST_DEVICE_KEY, REQUEST_ID).unwrap();
        assert_eq!(commitment.len(), 43);
        assert!(!commitment.contains('='));
        assert!(verify_commitment(
            &commitment,
            &guest.public_key(),
            &GUEST_DEVICE_KEY,
            REQUEST_ID
        ));
        let t = transcript(&guest.public_key(), &host.public_key(), REQUEST_ID, &GUEST_DEVICE_KEY);
        assert_eq!(
            guest.sas_with(&host.public_key(), &t).unwrap(),
            host.sas_with(&guest.public_key(), &t).unwrap()
        );
    }

    #[test]
    fn commitment_binds_every_input() {
        let (guest, other) = (factory().fallback_keys(), factory().fallback_keys());
        let commitment = guest.commitment(&GUEST_DEVICE_KEY, REQUEST_ID).unwrap();
        let eph = guest.public_key();
        assert!(verify_commitment(&commitment, &eph, &GUEST_DEVICE_KEY, REQUEST_ID));
        assert!(!verify_commitment(
            &commitment,
            &other.public_key(),
            &GUEST_DEVICE_KEY,
            REQUEST_ID
        ));
        assert!(!verify_commitment(&commitment, &eph, &[2u8; 32], REQUEST_ID));
        assert!(!verify_commitment(&commitment, &eph, &GUEST_DEVICE_KEY, "req_7f3b"));
        assert!(!verify_commitment(&commitment, b"short", &GUEST_DEVICE_KEY, REQUEST_ID));
        assert!(!verify_commitment(&commitment, &eph, &GUEST_DEVICE_KEY, ""));
        for bad in [
            String::new(),
            format!("{commitment}A"),
            commitment[..42].to_owned(),
            "ñ".repeat(43),
        ] {
            assert!(!verify_commitment(&bad, &eph, &GUEST_DEVICE_KEY, REQUEST_ID));
        }
        assert!(guest.commitment(b"short", REQUEST_ID).is_err());
        assert!(guest.commitment(&GUEST_DEVICE_KEY, "").is_err());
    }

    #[test]
    fn fallback_sas_rejects_inconsistent_or_invalid_transcripts() {
        let (guest, host, intruder) = (
            factory().fallback_keys(),
            factory().fallback_keys(),
            factory().fallback_keys(),
        );
        let t = transcript(&guest.public_key(), &host.public_key(), REQUEST_ID, &GUEST_DEVICE_KEY);
        let mut empty_id = t.clone();
        empty_id.request_id.clear();
        let mut short_device = t.clone();
        short_device.guest_device_public_key = b"short".to_vec();
        let bad: Vec<(&FallbackPairingKeys, Vec<u8>, FallbackTranscript)> = vec![
            (&host, intruder.public_key(), t.clone()),
            (&intruder, guest.public_key(), t.clone()),
            (
                &host,
                guest.public_key(),
                transcript(&guest.public_key(), &guest.public_key(), REQUEST_ID, &GUEST_DEVICE_KEY),
            ),
            (&host, guest.public_key(), empty_id),
            (&host, guest.public_key(), short_device),
            (&host, b"short".to_vec(), t.clone()),
            (
                &host,
                vec![0; 32],
                transcript(&[0; 32], &host.public_key(), REQUEST_ID, &GUEST_DEVICE_KEY),
            ),
            (&host, host.public_key(), t.clone()),
        ];
        for (keys, peer, call) in bad {
            assert_eq!(keys.sas_with(&peer, &call).unwrap_err().code, "integrity_failed");
            assert!(keys.grant_key_with(&peer, &call).is_err());
        }
    }

    #[test]
    fn fallback_grant_only_opens_for_the_sas_verified_host() {
        let (guest, host, intruder) = (
            factory().fallback_keys(),
            factory().fallback_keys(),
            factory().fallback_keys(),
        );
        let t = transcript(&guest.public_key(), &host.public_key(), REQUEST_ID, &GUEST_DEVICE_KEY);
        let grant = host.seal_grant(&guest.public_key(), b"sealed keyring", &t).unwrap();
        assert_eq!(
            guest.open_grant(&host.public_key(), &grant, &t).unwrap(),
            b"sealed keyring"
        );
        assert_ne!(
            host.seal_grant(&guest.public_key(), b"sealed keyring", &t).unwrap()[..12],
            grant[..12]
        );
        let forged = intruder
            .seal_grant(
                &guest.public_key(),
                b"attacker keyring",
                &transcript(
                    &guest.public_key(),
                    &intruder.public_key(),
                    REQUEST_ID,
                    &GUEST_DEVICE_KEY,
                ),
            )
            .unwrap();
        for bad in [
            forged,
            flip_bit(&grant, 0),
            flip_bit(&grant, 12 * 8),
            flip_bit(&grant, grant.len() * 8 - 1),
            grant[..20].to_vec(),
            Vec::new(),
            [grant.as_slice(), b"x"].concat(),
        ] {
            assert_eq!(
                guest.open_grant(&host.public_key(), &bad, &t).unwrap_err().code,
                "integrity_failed"
            );
        }
        let mut other_id = t.clone();
        other_id.request_id = "req_other".to_owned();
        assert!(guest.open_grant(&host.public_key(), &grant, &other_id).is_err());
        assert_eq!(
            host.seal_grant(&guest.public_key(), b"", &t).unwrap_err().code,
            "validation_failed"
        );
    }

    #[test]
    fn debug_output_hides_secrets() {
        let (host, _guest) = confirmed();
        assert_eq!(format!("{host:?}"), "PairingCryptoSession(role=host, state=confirmed)");
        assert_eq!(format!("{:?}", factory().fallback_keys()), "FallbackPairingKeys()");
    }

    #[test]
    fn fallback_sas_binds_the_transcript() {
        let deterministic = PairingCryptoFactory::new(Some(deterministic_random(b"fallback-transcript")));
        let (guest, host) = (deterministic.fallback_keys(), deterministic.fallback_keys());
        let base = transcript(&guest.public_key(), &host.public_key(), REQUEST_ID, &GUEST_DEVICE_KEY);
        let reference = host.sas_with(&guest.public_key(), &base).unwrap();
        let mut other_id = base.clone();
        other_id.request_id = "req_other".to_owned();
        assert_ne!(host.sas_with(&guest.public_key(), &other_id).unwrap(), reference);
        let mut other_device = base.clone();
        other_device.guest_device_public_key = (2u8..34).collect();
        assert_ne!(host.sas_with(&guest.public_key(), &other_device).unwrap(), reference);
        let intruder = deterministic.fallback_keys();
        let swapped = transcript(
            &intruder.public_key(),
            &host.public_key(),
            REQUEST_ID,
            &GUEST_DEVICE_KEY,
        );
        assert_ne!(host.sas_with(&intruder.public_key(), &swapped).unwrap(), reference);
        let roles_swapped = transcript(&host.public_key(), &guest.public_key(), REQUEST_ID, &GUEST_DEVICE_KEY);
        assert_ne!(host.sas_with(&guest.public_key(), &roles_swapped).unwrap(), reference);
    }

    #[test]
    fn fallback_number_agrees_on_both_sides() {
        let deterministic = PairingCryptoFactory::new(Some(deterministic_random(b"fallback-number")));
        let (guest, host) = (deterministic.fallback_keys(), deterministic.fallback_keys());
        let base = transcript(&guest.public_key(), &host.public_key(), REQUEST_ID, &GUEST_DEVICE_KEY);
        let number = host.sas_number_with(&guest.public_key(), &base).unwrap();
        assert_eq!(guest.sas_number_with(&host.public_key(), &base).unwrap(), number);
        assert!((10..=99).contains(&number));
    }

    #[test]
    fn sas_numbers_cover_ten_to_ninety_nine() {
        assert_eq!(sas_number_from_bits(&[0; 8]), 10);
        assert_eq!(sas_number_from_bits(&[0, 0, 0, 0, 0, 0, 0, 89]), 99);
        assert_eq!(sas_number_from_bits(&[0, 0, 0, 0, 0, 0, 0, 90]), 10);
        let seen: std::collections::HashSet<u8> = (0u16..2000)
            .map(|value| sas_number_from_bits(&(u64::from(value) * 7919).to_be_bytes()))
            .collect();
        assert_eq!(seen.len(), 90);
    }

    #[test]
    fn fallback_grant_key_agrees_and_is_separate_from_the_sas() {
        let (guest, host, intruder) = (
            factory().fallback_keys(),
            factory().fallback_keys(),
            factory().fallback_keys(),
        );
        let t = transcript(&guest.public_key(), &host.public_key(), REQUEST_ID, &GUEST_DEVICE_KEY);
        let guest_key = guest.grant_key_with(&host.public_key(), &t).unwrap();
        let host_key = host.grant_key_with(&guest.public_key(), &t).unwrap();
        assert_eq!(guest_key, host_key);
        assert_eq!(host_key.len(), 32);
        // Different HKDF info than the SAS: the SAS emojis are not the grant key's first 24 bits.
        assert_ne!(
            sas_from_bits(&host_key[..3]).unwrap(),
            host.sas_with(&guest.public_key(), &t).unwrap()
        );
        let mut other_id = t.clone();
        other_id.request_id = "req_other".to_owned();
        assert_ne!(host.grant_key_with(&guest.public_key(), &other_id).unwrap(), host_key);
        let intruder_t = transcript(
            &guest.public_key(),
            &intruder.public_key(),
            REQUEST_ID,
            &GUEST_DEVICE_KEY,
        );
        assert_ne!(
            intruder.grant_key_with(&guest.public_key(), &intruder_t).unwrap(),
            host_key
        );
        let mut empty_id = t.clone();
        empty_id.request_id.clear();
        for (keys, peer, call) in [
            (&host, intruder.public_key(), t.clone()),
            (&intruder, guest.public_key(), t.clone()),
            (&host, guest.public_key(), empty_id),
            (&host, host.public_key(), t.clone()),
        ] {
            assert_eq!(keys.grant_key_with(&peer, &call).unwrap_err().code, "integrity_failed");
        }
    }

    #[test]
    fn commitment_rejects_a_changed_last_character_and_debug_hides_the_password() {
        let guest = factory().fallback_keys();
        let commitment = guest.commitment(&GUEST_DEVICE_KEY, REQUEST_ID).unwrap();
        let last = if commitment.ends_with('A') { "B" } else { "A" };
        let changed = format!("{}{last}", &commitment[..42]);
        assert!(!verify_commitment(
            &changed,
            &guest.public_key(),
            &GUEST_DEVICE_KEY,
            REQUEST_ID
        ));
        let (host, _guest) = confirmed();
        let text = format!("{host:?}");
        assert!(!text.contains(std::str::from_utf8(PASSWORD).unwrap()));
        assert_eq!(format!("{:?}", factory()), "PairingCryptoFactory()");
    }
}
