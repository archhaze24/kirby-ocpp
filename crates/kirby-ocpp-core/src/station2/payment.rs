//! OCPP 2.1 payment: the integrated payment terminal (C17 to C23), remote starts with a
//! `DirectPayment` token (C24, C25) and the dynamic QR code (C25).
//!
//! The terminal and the payment service provider are simulated: what they report (the card
//! details, the PSP reference, the settlement result) are inputs of
//! [`Command2::PayByCard`](super::Command2::PayByCard). A card payment is a `DirectPayment`
//! token whose `additionalInfo` lists the `PaymentCtrlr.PaymentDetails`. It is authorized
//! locally, or with `Authorize` when `AuthorizeDirectPayment` is set, and then handled like a
//! presented token. The first `TransactionEvent` that carries it also carries
//! `transactionLimit.maxCost` = `AuthorizationAmount` (C18.FR.06).
//!
//! A card payment session ends in one of three ways:
//!
//! * the authorization ends before a transaction started (C19): with `AuthorizeDirectPayment`
//!   a `NotifySettlement` with `Canceled` follows;
//! * its transaction ends without cost (C20): `NotifySettlement` with `Canceled` and the
//!   transaction id;
//! * its transaction ends with cost (C21, C22): unless `SettlementByCSMS`, `NotifySettlement`
//!   with the settlement result of the command, the amount (the local total including tax,
//!   else the `totalCost` of the `Ended` answer, else the last cost the CSMS reported) and,
//!   for `Settled` without `ReceiptByCSMS`, a receipt id and URL.
//!
//! Settlements are sent after the `Ended` event was answered, one at a time, kept while the
//! station is offline (at most [`MAX_SETTLEMENTS`]) and persisted. With
//! `IncrementalAuthorizationAmount` above 0 the authorization of a card payment grows by that
//! amount when the cost reaches the authorization minus `IncrementalAuthorizationThreshold`
//! (C23), reported as a `LimitSet` event with the new `maxCost`.
//!
//! `WebPaymentUrl` builds the URL of the dynamic QR code from `WebPaymentsCtrlr.URLTemplate`
//! with a TOTP v1 ([`totp_v1`]); the requested limits are remembered for the EVSE for three
//! validity periods (at least while a web payment hold of the EVSE lasts) and go with the
//! next `DirectPayment` remote start there.
//! `NotifyWebPaymentStarted` holds the EVSE for local starts for `timeout` seconds or until a
//! `RequestStartTransaction` arrives (C25.FR.22).

mod totp;

use std::collections::{BTreeMap, BTreeSet, VecDeque};
use std::time::Duration;

use chrono::{DateTime, SecondsFormat, Utc};
use percent_encoding::{AsciiSet, CONTROLS, utf8_percent_encode};
use serde::{Deserialize, Serialize};
use serde_json::{Map, Value, json};
use tokio::sync::oneshot;
use uuid::Uuid;

pub use self::totp::totp_v1;
use super::actor::{Station2Actor, TimerKey2};
use super::authorization::AuthDecision;
use super::calls::call_failure;
use super::command::Outcome2;
use super::device_model::{PAYMENT, PAYMENT_DETAILS, WEB_PAYMENTS};
use super::link::sanitize;
use super::tariff::AuthorizationTariff;
use super::transactions::{ActiveTx, TransactionLimit2};
use super::types::{IdTokenRef, Origin2, Reply2};
use crate::error::{CallError, StationError};
use crate::ocpp::Protocol;
use crate::ocpp::responder::ReplyHandle;
use crate::ocpp::v2::messages::{Authorize, AuthorizeRequest, TransactionEventKind};
use crate::ocpp::v2::types::{AdditionalInfo, IdTokenType};
use crate::platform::time::{self, Instant};
use crate::station::LogLevel;

/// The CSMS action that starts a web payment hold.
pub(super) const NOTIFY_WEB_PAYMENT_STARTED: &str = "NotifyWebPaymentStarted";
const NOTIFY_SETTLEMENT: &str = "NotifySettlement";
const VAT_NUMBER_VALIDATION: &str = "VatNumberValidation";
/// The token type of a payment card or a payment kiosk.
const DIRECT_PAYMENT: &str = "DirectPayment";
/// Settlements kept while they cannot be sent.
pub(super) const MAX_SETTLEMENTS: usize = 16;
/// Card payment sessions kept (open ones and ended ones waiting for their `Ended` answer).
const MAX_SESSIONS: usize = 16;
/// The longest web payment hold.
const MAX_HOLD_SECS: u64 = 86_400;
/// Longest `pspRef`, `additionalIdToken` and `vatNumber` (2.1 schemas).
const MAX_PSP_REF: usize = 255;
const MAX_VAT_NUMBER: usize = 20;
/// Characters escaped in a URL path segment.
const SEGMENT: &AsciiSet = &CONTROLS
    .add(b' ')
    .add(b'"')
    .add(b'#')
    .add(b'%')
    .add(b'/')
    .add(b'<')
    .add(b'>')
    .add(b'?')
    .add(b'`')
    .add(b'{')
    .add(b'}');

/// What the payment terminal reports when it settles a card payment.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, Serialize, Deserialize)]
pub enum SettlementOutcome {
    /// The amount was settled (C21).
    #[default]
    Settled,
    /// The payment service provider refused the settlement (C22.FR.01).
    Rejected,
    /// The settlement failed for technical reasons (C22.FR.02).
    Failed,
}

impl SettlementOutcome {
    fn wire(self) -> &'static str {
        match self {
            Self::Settled => "Settled",
            Self::Rejected => "Rejected",
            Self::Failed => "Failed",
        }
    }
}

/// A card payment of the integrated terminal, from its authorization to its settlement.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct PaymentSession {
    pub evse: u32,
    /// The PSP reference: the `idToken` of the `DirectPayment` token.
    pub psp_ref: String,
    /// The CSMS was asked with `Authorize` (`AuthorizeDirectPayment`).
    pub authorized_by_csms: bool,
    /// The result the terminal reports at settlement.
    pub settlement: SettlementOutcome,
    /// The transaction the payment pays for, once an event named the token.
    #[serde(default)]
    pub transaction_id: Option<String>,
    /// The amount reserved on the card; grows with incremental authorization (C23).
    pub authorized_amount: f64,
    /// The cost of the transaction when it ended.
    #[serde(default)]
    pub last_cost: Option<f64>,
    /// The energy of the transaction when it ended, Wh.
    #[serde(default)]
    pub energy_wh: f64,
}

/// A `NotifySettlement` request waiting to be sent.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct PendingSettlement {
    pub request: Value,
}

/// An accepted VAT number for the receipt of a card payment.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct VatEntry {
    /// The EVSE it was validated for; 0 for the whole station.
    pub evse: u32,
    pub vat_number: String,
    /// The `company` (`AddressType`) of the answer, when the CSMS sent one.
    #[serde(default)]
    pub company: Option<Value>,
}

/// The payment state of the state file.
#[derive(Debug, Clone, PartialEq, Default, Serialize, Deserialize)]
#[serde(default)]
pub struct PaymentPersist {
    pub sessions: Vec<PaymentSession>,
    pub settlements: Vec<PendingSettlement>,
    pub vat: Vec<VatEntry>,
}

/// A web payment of one EVSE as the snapshot shows it.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct WebPaymentView {
    pub evse: u32,
    /// The last QR code URL built for the EVSE, while its limits are remembered.
    pub url: Option<String>,
    /// The limits of `url` are remembered until then.
    pub url_valid_until: Option<DateTime<Utc>>,
    /// Local starts are held until then (`NotifyWebPaymentStarted`).
    pub held_until: Option<DateTime<Utc>>,
}

/// The payment part of the snapshot.
#[derive(Debug, Clone, PartialEq, Default, Serialize, Deserialize)]
#[serde(default)]
pub struct PaymentView {
    /// Card payments not settled yet.
    pub sessions: Vec<PaymentSession>,
    /// EVSEs with a QR code URL or a web payment hold.
    pub web_payments: Vec<WebPaymentView>,
    /// `NotifySettlement` requests not answered yet.
    pub pending_settlements: usize,
    /// The receipt URL of the last settlement (from the request or the CSMS's answer).
    pub last_receipt_url: Option<String>,
}

/// The limit a payment token brings to its transaction.
#[derive(Debug, Clone)]
struct StartLimit {
    token: String,
    limit: TransactionLimit2,
}

/// A QR code URL and the limits it asked for.
#[derive(Debug, Clone)]
struct WebRequest {
    url: String,
    limit: TransactionLimit2,
    expires: Instant,
    expires_utc: DateTime<Utc>,
}

/// A web payment hold of an EVSE.
#[derive(Debug, Clone, Copy)]
struct Hold {
    until: Instant,
    until_utc: DateTime<Utc>,
}

/// The payment state of the actor.
#[derive(Debug, Default)]
pub(crate) struct PaymentState {
    sessions: VecDeque<PaymentSession>,
    settlements: VecDeque<PendingSettlement>,
    settlement_in_flight: bool,
    vat: BTreeMap<u32, VatEntry>,
    start_limits: BTreeMap<u32, StartLimit>,
    web: BTreeMap<u32, WebRequest>,
    holds: BTreeMap<u32, Hold>,
    last_receipt_url: Option<String>,
}

fn is_direct_payment(token: &IdTokenRef) -> bool {
    token.kind.as_str() == DIRECT_PAYMENT
}

/// `base` with the fields `update` sets.
fn merged(base: TransactionLimit2, update: TransactionLimit2) -> TransactionLimit2 {
    TransactionLimit2 {
        max_energy_wh: update.max_energy_wh.or(base.max_energy_wh),
        max_time_s: update.max_time_s.or(base.max_time_s),
        max_cost: update.max_cost.or(base.max_cost),
    }
}

/// A short random reference such as `PSP-1A2B3C4D5E6F`.
fn reference(prefix: &str) -> String {
    let id = Uuid::new_v4().simple().to_string().to_uppercase();
    format!("{prefix}-{}", id.get(..12).unwrap_or(&id))
}

/// The simulated value of a payment detail the command did not give.
fn simulated_detail(kind: &str, psp_ref: &str) -> String {
    match kind {
        "PspRef" => psp_ref.to_owned(),
        "SessionRef" => format!("SESSION-{psp_ref}"),
        "MerchantRef" => "MERCHANT-1".to_owned(),
        "PaymentBrand" => "VISA".to_owned(),
        "ReadingMethod" => "Contactless".to_owned(),
        "PaymentRecognition" => "Card".to_owned(),
        "CardBin" => "424242".to_owned(),
        "CardExpiryDate" => "12/30".to_owned(),
        "HashedCardNr" => "6b2f3c1d9e8a7f60".to_owned(),
        "WalletUserId" => "wallet-1".to_owned(),
        // CardLast4Digits and anything else.
        _ => "4242".to_owned(),
    }
}

/// A number for a URL query: whole numbers without a fraction.
fn query_number(value: f64) -> String {
    if value.fract() == 0.0 && value.abs() < 1e15 {
        #[allow(
            clippy::cast_possible_truncation,
            reason = "whole numbers below 1e15 convert exactly"
        )]
        let whole = value as i64;
        whole.to_string()
    } else {
        value.to_string()
    }
}

impl PaymentState {
    fn session_by_transaction(&mut self, id: &str) -> Option<&mut PaymentSession> {
        self.sessions
            .iter_mut()
            .find(|session| session.transaction_id.as_deref() == Some(id))
    }

    /// The transaction event `kind` is being built for `tx` and carries `id_token` (when it
    /// does). Binds a card payment to its transaction, notes the cost of an ending one, and
    /// returns the limit a payment token brings when this is the event that names it.
    pub(super) fn on_event_built(
        &mut self,
        tx: &mut ActiveTx,
        kind: TransactionEventKind,
        id_token: Option<&IdTokenRef>,
        explicit_limit: Option<&TransactionLimit2>,
    ) -> Option<TransactionLimit2> {
        let token = id_token.filter(|token| is_direct_payment(token));
        if let Some(token) = token
            && let Some(session) = self.sessions.iter_mut().find(|session| {
                session.evse == tx.evse
                    && session.transaction_id.is_none()
                    && session.psp_ref == token.id_token
            })
        {
            session.transaction_id = Some(tx.id.0.clone());
        }
        if kind == TransactionEventKind::Ended {
            if let Some(session) = self.session_by_transaction(&tx.id.0) {
                session.last_cost = tx.total_cost;
                session.energy_wh = tx.energy_wh;
            }
            return None;
        }
        let token = token?;
        if explicit_limit.is_some() {
            return None;
        }
        let pending = self.start_limits.get(&tx.evse)?;
        if pending.token != token.id_token {
            return None;
        }
        let limit = pending.limit;
        self.start_limits.remove(&tx.evse);
        tx.limit = merged(tx.limit, limit);
        Some(limit)
    }

    /// A web payment hold keeps the QR code limits of its EVSE at least as long as the hold
    /// (C25.FR.04-06): the driver may pay after the URL's own lifetime.
    fn keep_web_request_for_hold(&mut self, evse: u32) {
        if let (Some(hold), Some(request)) = (self.holds.get(&evse), self.web.get_mut(&evse)) {
            request.expires = request.expires.max(hold.until);
            request.expires_utc = request.expires_utc.max(hold.until_utc);
        }
    }

    fn push_session(&mut self, session: PaymentSession) -> Option<PaymentSession> {
        let dropped = (self.sessions.len() >= MAX_SESSIONS)
            .then(|| self.sessions.pop_front())
            .flatten();
        self.sessions.push_back(session);
        dropped
    }

    fn view(&self) -> PaymentView {
        let evses: BTreeSet<u32> = self.web.keys().chain(self.holds.keys()).copied().collect();
        PaymentView {
            sessions: self.sessions.iter().cloned().collect(),
            web_payments: evses
                .into_iter()
                .map(|evse| WebPaymentView {
                    evse,
                    url: self.web.get(&evse).map(|request| request.url.clone()),
                    url_valid_until: self.web.get(&evse).map(|request| request.expires_utc),
                    held_until: self.holds.get(&evse).map(|hold| hold.until_utc),
                })
                .collect(),
            pending_settlements: self.settlements.len(),
            last_receipt_url: self.last_receipt_url.clone(),
        }
    }
}

impl Station2Actor {
    // ---- device model --------------------------------------------------------------

    fn payment_flag(&self, component: &str, variable: &str) -> bool {
        self.dm_text(component, variable).as_deref() == Some("true")
    }

    fn payment_number(&self, variable: &str) -> f64 {
        self.dm_text(PAYMENT, variable)
            .and_then(|text| text.parse::<f64>().ok())
            .filter(|value| value.is_finite())
            .unwrap_or(0.0)
    }

    fn payment_list(&self, component: &str, variable: &str) -> Vec<String> {
        self.dm_text(component, variable)
            .unwrap_or_default()
            .split(',')
            .filter(|item| !item.is_empty())
            .map(str::to_owned)
            .collect()
    }

    fn require_v21(&self, what: &str) -> Result<(), StationError> {
        if self.protocol() == Protocol::V21 {
            Ok(())
        } else {
            Err(StationError::InvalidState {
                connector: None,
                reason: format!("{what} requires OCPP 2.1"),
            })
        }
    }

    fn require_evse(&self, evse: u32) -> Result<(), StationError> {
        if self.evse(evse).is_some() {
            Ok(())
        } else {
            Err(StationError::InvalidArgument(format!(
                "EVSE {evse} does not exist"
            )))
        }
    }

    /// `WebPaymentsCtrlr.SharedSecret` from the secrets file; a 2.1 station without one
    /// generates a random one and keeps it in the secrets file. A secrets file that exists but
    /// cannot be read (`locked`) may hold the secret the CSMS set: none is made up then.
    pub(super) fn payment_restore_secret(&mut self, secret: Option<String>, locked: bool) {
        match secret {
            Some(secret) => self.dm.set_web_payment_secret(Some(secret)),
            None if self.protocol() == Protocol::V21 && locked => self.log(
                LogLevel::Warn,
                "the secrets file cannot be read: WebPaymentsCtrlr.SharedSecret stays unset \
                 until the CSMS sets it"
                    .to_owned(),
            ),
            None if self.protocol() == Protocol::V21 => {
                let generated = Uuid::new_v4().simple().to_string();
                self.dm.set_web_payment_secret(Some(generated));
                self.mark_secrets_dirty();
            }
            None => {}
        }
    }

    /// A `DirectPayment` token of a remote start is checked with the CSMS only with
    /// `PaymentCtrlr.AuthorizeDirectPayment`.
    pub(super) fn direct_payment_skips_authorize(&self, token: &IdTokenRef) -> bool {
        self.protocol() == Protocol::V21
            && is_direct_payment(token)
            && !self.payment_flag(PAYMENT, "AuthorizeDirectPayment")
    }

    // ---- card payment (C18) --------------------------------------------------------

    /// The `DirectPayment` token of a card the terminal approved.
    fn card_token(
        &self,
        psp_ref: Option<String>,
        details: &BTreeMap<String, String>,
    ) -> Result<IdTokenRef, StationError> {
        self.require_v21("a card payment")?;
        if !self.payment_flag(PAYMENT, "Enabled") {
            return Err(StationError::InvalidState {
                connector: None,
                reason: "the payment terminal is disabled (PaymentCtrlr.Enabled)".to_owned(),
            });
        }
        for (kind, value) in details {
            if !PAYMENT_DETAILS.split(',').any(|known| known == kind) {
                return Err(StationError::InvalidArgument(format!(
                    "unknown payment detail `{}` (expected one of {})",
                    sanitize(kind),
                    PAYMENT_DETAILS.replace(',', ", ")
                )));
            }
            if value.is_empty() || value.chars().count() > MAX_PSP_REF {
                return Err(StationError::InvalidArgument(format!(
                    "payment detail `{kind}` needs 1 to {MAX_PSP_REF} characters"
                )));
            }
        }
        let psp_ref = match psp_ref {
            Some(text) if text.is_empty() || text.chars().count() > MAX_PSP_REF => {
                return Err(StationError::InvalidArgument(format!(
                    "`psp_ref` needs 1 to {MAX_PSP_REF} characters"
                )));
            }
            Some(text) => text,
            None => reference("PSP"),
        };
        let additional_info = self
            .payment_list(PAYMENT, "PaymentDetails")
            .into_iter()
            .map(|kind| AdditionalInfo {
                additional_id_token: details
                    .get(&kind)
                    .cloned()
                    .unwrap_or_else(|| simulated_detail(&kind, &psp_ref)),
                kind,
                custom_data: None,
            })
            .collect();
        Ok(IdTokenRef {
            id_token: psp_ref,
            kind: IdTokenType::Other(DIRECT_PAYMENT.to_owned()),
            additional_info,
        })
    }

    /// `Command2::PayByCard`.
    pub(super) fn cmd_pay_by_card(
        &mut self,
        evse: Option<u32>,
        psp_ref: Option<String>,
        details: &BTreeMap<String, String>,
        settlement: SettlementOutcome,
        reply: Reply2,
    ) {
        let prepared = self.card_token(psp_ref, details).and_then(|token| {
            let picked = self.pick_evse(evse, &token, None, false)?;
            self.web_payment_hold(picked.0)?;
            Ok((token, picked))
        });
        let (token, picked) = match prepared {
            Ok(prepared) => prepared,
            Err(error) => {
                // The requester may have gone away; nothing to do about that.
                let _ = reply.send(Err(error));
                return;
            }
        };
        self.log(
            LogLevel::Info,
            format!(
                "payment card approved by the payment service provider: {}",
                sanitize(&token.id_token)
            ),
        );
        if self.payment_flag(PAYMENT, "AuthorizeDirectPayment") {
            let presented = token.clone();
            if self.link.conn.is_some() && self.may_send("Authorize", Origin2::Station).is_ok() {
                // C18.FR.04: the CSMS is asked whatever `AuthCtrlr.Enabled` says.
                let request = AuthorizeRequest {
                    id_token: token.to_wire(),
                    certificate: None,
                    iso15118_certificate_hash_data: None,
                    custom_data: None,
                };
                self.call::<Authorize>(Origin2::Station, &request, move |actor, result| {
                    let answered = result.is_ok();
                    let decision = actor.decision_from_answer(&presented, result);
                    actor.finish_card_payment(
                        picked, presented, decision, answered, settlement, reply,
                    );
                });
            } else {
                // Offline: the offline rules decide (C12, C15); the CSMS never sees the card.
                self.authorize_asking_csms(token, Some(picked.0), move |actor, decision| {
                    actor
                        .finish_card_payment(picked, presented, decision, false, settlement, reply);
                });
            }
        } else {
            // C18.FR.03
            let decision = AuthDecision::Accepted(None, AuthorizationTariff::Default);
            self.finish_card_payment(picked, token, decision, false, settlement, reply);
        }
    }

    /// Hands a decided card payment to the token flow. The outcome is a `Response` with
    /// `status`, `transaction_id`, `evse` and `psp_ref`.
    fn finish_card_payment(
        &mut self,
        picked: (u32, bool),
        token: IdTokenRef,
        decision: AuthDecision,
        authorized_by_csms: bool,
        settlement: SettlementOutcome,
        reply: Reply2,
    ) {
        let evse = picked.0;
        let accepted = matches!(
            decision,
            AuthDecision::Accepted(..) | AuthDecision::Offline { accepted: true, .. }
        );
        let psp_ref = token.id_token.clone();
        if accepted {
            let amount = self.payment_number("AuthorizationAmount");
            let session = PaymentSession {
                evse,
                psp_ref: psp_ref.clone(),
                authorized_by_csms,
                settlement,
                transaction_id: None,
                authorized_amount: amount,
                last_cost: None,
                energy_wh: 0.0,
            };
            if let Some(dropped) = self.payment.push_session(session) {
                self.log(
                    LogLevel::Warn,
                    format!(
                        "too many card payments: {} is forgotten",
                        sanitize(&dropped.psp_ref)
                    ),
                );
            }
            self.payment.start_limits.insert(
                evse,
                StartLimit {
                    token: psp_ref.clone(),
                    limit: TransactionLimit2 {
                        max_cost: Some(amount),
                        ..TransactionLimit2::default()
                    },
                },
            );
            self.mark_dirty();
        }
        let (inner, mut answer) = oneshot::channel();
        let kept = token.clone();
        self.finish_presentation(picked, token, decision, inner);
        let token = kept;
        let outcome = answer.try_recv().unwrap_or(Err(StationError::Stopped));
        if accepted && !self.card_token_in_use(evse, &token) {
            // C18.FR.07: the terminal releases the authorization amount.
            self.forget_card_payment(evse, &psp_ref);
            self.log(
                LogLevel::Warn,
                format!(
                    "card payment {} not used on EVSE {evse}: the payment terminal releases it",
                    sanitize(&psp_ref)
                ),
            );
        } else if !accepted {
            self.log(
                LogLevel::Warn,
                format!(
                    "card payment {} not authorized: the payment terminal cancels it",
                    sanitize(&psp_ref)
                ),
            );
        }
        let answer = outcome.map(|outcome| {
            let (status, transaction_id) = match outcome {
                Outcome2::TransactionStarted { transaction_id, .. } => {
                    ("Accepted".to_owned(), Some(transaction_id))
                }
                Outcome2::Authorized { status, .. } => (status, None),
                _ => ("Accepted".to_owned(), None),
            };
            let transaction_id = transaction_id.or_else(|| {
                self.active_tx(evse)
                    .filter(|tx| tx.token.as_ref() == Some(&token))
                    .map(|tx| tx.id.0.clone())
            });
            Outcome2::Response {
                payload: json!({
                    "status": status,
                    "transaction_id": transaction_id,
                    "evse": evse,
                    "psp_ref": psp_ref,
                }),
            }
        });
        let _ = reply.send(answer);
    }

    /// Whether `token` authorizes `evse`: its transaction, or an authorization waiting for
    /// a start point.
    fn card_token_in_use(&self, evse: u32, token: &IdTokenRef) -> bool {
        self.authorized_token(evse) == Some(token)
            || self
                .active_tx(evse)
                .is_some_and(|tx| tx.token.as_ref() == Some(token))
    }

    fn forget_card_payment(&mut self, evse: u32, psp_ref: &str) -> Option<PaymentSession> {
        if self
            .payment
            .start_limits
            .get(&evse)
            .is_some_and(|pending| pending.token == psp_ref)
        {
            self.payment.start_limits.remove(&evse);
        }
        let position = self.payment.sessions.iter().position(|session| {
            session.evse == evse && session.psp_ref == psp_ref && session.transaction_id.is_none()
        })?;
        self.mark_dirty();
        self.payment.sessions.remove(position)
    }

    /// The authorization of `token` on `evse` ended without a transaction (C19): a card
    /// payment authorized by the CSMS is canceled with `NotifySettlement`.
    pub(super) fn payment_authorization_dropped(&mut self, evse: u32, token: &IdTokenRef) {
        if !is_direct_payment(token)
            || self
                .active_tx(evse)
                .is_some_and(|tx| tx.token.as_ref() == Some(token))
        {
            return;
        }
        let Some(session) = self.forget_card_payment(evse, &token.id_token) else {
            return;
        };
        self.log(
            LogLevel::Info,
            format!(
                "card payment {} canceled before a transaction started: the payment terminal releases it",
                sanitize(&session.psp_ref)
            ),
        );
        if session.authorized_by_csms {
            // C19.FR.02
            let request = self.settlement_request(&session, None, "Canceled", 0.0);
            self.queue_settlement(request);
        }
    }

    // ---- incremental authorization (C23) ----------------------------------------------

    /// Raises the authorization of the card payment on `evse` when its cost reached the
    /// authorized amount minus `IncrementalAuthorizationThreshold`.
    pub(super) fn payment_raise_authorization(&mut self, evse: u32) {
        if self.protocol() != Protocol::V21 {
            return;
        }
        let step = self.payment_number("IncrementalAuthorizationAmount");
        if step <= 0.0 {
            return;
        }
        let threshold = self.payment_number("IncrementalAuthorizationThreshold");
        let Some((id, cost, current)) = self
            .active_tx(evse)
            .and_then(|tx| Some((tx.id.0.clone(), tx.total_cost?, tx.limit.max_cost)))
        else {
            return;
        };
        let Some(session) = self.payment.session_by_transaction(&id) else {
            return;
        };
        if cost < session.authorized_amount - threshold {
            return;
        }
        session.authorized_amount += step;
        let amount = session.authorized_amount;
        let psp_ref = sanitize(&session.psp_ref);
        self.log(
            LogLevel::Info,
            format!("card payment {psp_ref}: authorization raised to {amount}"),
        );
        self.mark_dirty();
        // C23.FR.02: the limit grows with the authorization. A higher limit (one the CSMS
        // set) already covers it and stays.
        if current.is_some_and(|limit| limit >= amount) {
            return;
        }
        self.tx_limit_set(
            evse,
            TransactionLimit2 {
                max_cost: Some(amount),
                ..TransactionLimit2::default()
            },
        );
    }

    // ---- settlement (C20, C21, C22) ---------------------------------------------------

    fn settlement_request(
        &self,
        session: &PaymentSession,
        transaction_id: Option<&str>,
        status: &str,
        amount: f64,
    ) -> Value {
        let mut request = Map::new();
        if let Some(id) = transaction_id {
            request.insert("transactionId".to_owned(), json!(id));
        }
        request.insert("pspRef".to_owned(), json!(session.psp_ref));
        request.insert("status".to_owned(), json!(status));
        request.insert("settlementAmount".to_owned(), json!(amount));
        request.insert(
            "settlementTime".to_owned(),
            json!(
                self.clock
                    .now_utc()
                    .to_rfc3339_opts(SecondsFormat::Millis, true)
            ),
        );
        Value::Object(request)
    }

    /// The `Ended` event of `transaction_id` was answered (or given up): settles the card
    /// payment of that transaction.
    pub(super) fn payment_on_ended(
        &mut self,
        transaction_id: &str,
        request: &Value,
        answer: &Value,
    ) {
        let Some(position) = self
            .payment
            .sessions
            .iter()
            .position(|session| session.transaction_id.as_deref() == Some(transaction_id))
        else {
            return;
        };
        let Some(session) = self.payment.sessions.remove(position) else {
            return;
        };
        self.mark_dirty();
        // The VAT number belongs to this payment, whatever its end; only a receipt shows it.
        let vat = self
            .payment
            .vat
            .remove(&session.evse)
            .or_else(|| self.payment.vat.remove(&0));
        let local = request
            .pointer("/costDetails/totalCost/total/inclTax")
            .or_else(|| request.pointer("/costDetails/totalCost/total/exclTax"))
            .and_then(Value::as_f64);
        let central = answer.get("totalCost").and_then(Value::as_f64);
        let amount = local.or(central).or(session.last_cost);
        let psp_ref = sanitize(&session.psp_ref);
        if amount.map_or(session.energy_wh <= 0.0, |amount| amount <= 0.0) {
            // C20.FR.04/05: nothing to pay; the terminal releases the authorization.
            self.log(
                LogLevel::Info,
                format!("card payment {psp_ref}: no cost, the payment is canceled"),
            );
            let request = self.settlement_request(&session, Some(transaction_id), "Canceled", 0.0);
            self.queue_settlement(request);
            return;
        }
        if self.payment_flag(PAYMENT, "SettlementByCSMS") {
            // C21.FR.05/06
            self.log(
                LogLevel::Info,
                format!(
                    "card payment {psp_ref}: the CSMS settles it (PaymentCtrlr.SettlementByCSMS)"
                ),
            );
            return;
        }
        let amount = amount.unwrap_or(0.0);
        let mut request = self.settlement_request(
            &session,
            Some(transaction_id),
            session.settlement.wire(),
            amount,
        );
        if session.settlement == SettlementOutcome::Settled
            && !self.payment_flag(PAYMENT, "ReceiptByCSMS")
        {
            // C21.FR.04: the terminal made the receipt.
            let receipt = reference("R");
            request["receiptId"] = json!(receipt);
            let server = self
                .dm_text(PAYMENT, "ReceiptServerUrl")
                .unwrap_or_default();
            if !server.is_empty() {
                request["receiptUrl"] =
                    json!(format!("{}/{receipt}", server.trim_end_matches('/')));
            }
        }
        // C22.FR.01/02: a rejected or failed settlement carries no receipt information.
        if session.settlement == SettlementOutcome::Settled
            && let Some(vat) = vat
        {
            request["vatNumber"] = json!(vat.vat_number);
            if let Some(company) = vat.company {
                request["vatCompany"] = company;
            }
        }
        self.log(
            LogLevel::Info,
            format!(
                "card payment {psp_ref}: {} for {amount}",
                session.settlement.wire()
            ),
        );
        self.queue_settlement(request);
    }

    fn queue_settlement(&mut self, request: Value) {
        let settlements = &mut self.payment.settlements;
        if settlements.len() >= MAX_SETTLEMENTS {
            // The one in flight stays at the front.
            let oldest = usize::from(self.payment.settlement_in_flight);
            settlements.remove(oldest);
            self.log(
                LogLevel::Warn,
                format!("more than {MAX_SETTLEMENTS} settlements wait: the oldest is dropped"),
            );
        }
        self.payment
            .settlements
            .push_back(PendingSettlement { request });
        self.flush_now();
        self.flush_settlements();
    }

    /// Sends the next waiting `NotifySettlement`, one at a time.
    pub(super) fn flush_settlements(&mut self) {
        if self.payment.settlement_in_flight
            || self.link.conn.is_none()
            || self.may_send(NOTIFY_SETTLEMENT, Origin2::Station).is_err()
        {
            return;
        }
        let Some(next) = self.payment.settlements.front() else {
            return;
        };
        let request = next.request.clone();
        self.payment.settlement_in_flight = true;
        self.call_raw(
            Origin2::Station,
            NOTIFY_SETTLEMENT,
            request.clone(),
            true,
            Box::new(move |actor, result| {
                actor.payment.settlement_in_flight = false;
                match result {
                    // Kept for the next connection.
                    Err(
                        CallError::Closed { .. }
                        | CallError::NotConnected
                        | CallError::NotRegistered { .. },
                    ) => return,
                    Ok(answer) => {
                        // C21.FR.03: the CSMS made the receipt.
                        let url = answer
                            .get("receiptUrl")
                            .or_else(|| request.get("receiptUrl"))
                            .and_then(Value::as_str);
                        if let Some(url) = url {
                            actor.log(LogLevel::Info, format!("receipt: {}", sanitize(url)));
                            actor.payment.last_receipt_url = Some(url.to_owned());
                        }
                    }
                    Err(error) => actor.log(
                        LogLevel::Warn,
                        format!("NotifySettlement not delivered: {error}"),
                    ),
                }
                actor.payment.settlements.pop_front();
                actor.flush_now();
                actor.flush_settlements();
            }),
        );
    }

    // ---- VAT number (C18.FR.08) -------------------------------------------------------

    /// `Command2::ValidateVatNumber`.
    pub(super) fn cmd_validate_vat_number(
        &mut self,
        vat_number: String,
        evse: Option<u32>,
        reply: Reply2,
    ) {
        let checked = self.require_v21("VAT number validation").and_then(|()| {
            if vat_number.is_empty() || vat_number.chars().count() > MAX_VAT_NUMBER {
                return Err(StationError::InvalidArgument(format!(
                    "`vat_number` needs 1 to {MAX_VAT_NUMBER} characters"
                )));
            }
            evse.map_or(Ok(()), |evse| self.require_evse(evse))
        });
        if let Err(error) = checked {
            let _ = reply.send(Err(error));
            return;
        }
        let mut request = json!({ "vatNumber": vat_number });
        if let Some(evse) = evse {
            request["evseId"] = json!(evse);
        }
        self.call_raw(
            Origin2::Station,
            VAT_NUMBER_VALIDATION,
            request,
            true,
            Box::new(move |actor, result| {
                let answer = result.map_err(call_failure).map(|answer| {
                    if answer.get("status").and_then(Value::as_str) == Some("Accepted") {
                        let number = answer
                            .get("vatNumber")
                            .and_then(Value::as_str)
                            .map_or(vat_number, str::to_owned);
                        let key = evse.unwrap_or(0);
                        actor.payment.vat.insert(
                            key,
                            VatEntry {
                                evse: key,
                                vat_number: number,
                                company: answer.get("company").cloned(),
                            },
                        );
                        actor.mark_dirty();
                    }
                    Outcome2::Response { payload: answer }
                });
                let _ = reply.send(answer);
            }),
        );
    }

    // ---- QR code and web payment (C25) ------------------------------------------------

    /// `Command2::WebPaymentUrl`: the URL of the dynamic QR code of `evse`.
    pub(super) fn web_payment_url(
        &mut self,
        evse: u32,
        limit: TransactionLimit2,
    ) -> Result<Outcome2, StationError> {
        self.require_v21("a web payment")?;
        self.require_evse(evse)?;
        if !self.payment_flag(WEB_PAYMENTS, "Enabled") {
            return Err(StationError::InvalidState {
                connector: None,
                reason: "web payments are disabled (WebPaymentsCtrlr.Enabled)".to_owned(),
            });
        }
        let template = self
            .dm_text(WEB_PAYMENTS, "URLTemplate")
            .unwrap_or_default();
        if template.is_empty() {
            return Err(StationError::InvalidState {
                connector: None,
                reason: "WebPaymentsCtrlr.URLTemplate is empty".to_owned(),
            });
        }
        let query = self.web_payment_query(limit)?;
        let secret = self
            .dm
            .web_payment_secret()
            .ok_or_else(|| StationError::InvalidState {
                connector: None,
                reason: "WebPaymentsCtrlr.SharedSecret is not set".to_owned(),
            })?
            .to_owned();
        self.finish_web_payment_url(evse, limit, &template, &query, &secret)
    }

    /// The query parameters of the requested limits (C25.FR.03-06, C25.FR.56-58), each one
    /// checked against `WebPaymentsCtrlr.URLParameters`.
    fn web_payment_query(&self, limit: TransactionLimit2) -> Result<Vec<String>, StationError> {
        let supported = self.payment_list(WEB_PAYMENTS, "URLParameters");
        let numbers = [limit.max_energy_wh, limit.max_cost];
        if numbers
            .iter()
            .flatten()
            .any(|value| !value.is_finite() || *value <= 0.0)
            || limit.max_time_s.is_some_and(|value| value <= 0)
        {
            return Err(StationError::InvalidArgument(
                "web payment limits must be positive".to_owned(),
            ));
        }
        let mut query = Vec::new();
        for (key, field, value) in [
            (
                "maxenergy",
                "max_energy_wh",
                limit.max_energy_wh.map(query_number),
            ),
            (
                "maxtime",
                "max_time_s",
                limit.max_time_s.map(|s| s.to_string()),
            ),
            ("maxcost", "max_cost", limit.max_cost.map(query_number)),
        ] {
            let Some(value) = value else {
                continue;
            };
            if !supported.iter().any(|name| name == key) {
                return Err(StationError::InvalidArgument(format!(
                    "`{field}` needs `{key}` in WebPaymentsCtrlr.URLParameters"
                )));
            }
            query.push(format!("{key}={value}"));
        }
        Ok(query)
    }

    /// Fills in the template (C25.FR.50-53), adds the query and remembers the request.
    fn finish_web_payment_url(
        &mut self,
        evse: u32,
        limit: TransactionLimit2,
        template: &str,
        query: &[String],
        secret: &str,
    ) -> Result<Outcome2, StationError> {
        let validity = self.dm.uint(WEB_PAYMENTS, "ValidityTime", None).max(1);
        let length = usize::try_from(self.dm.uint(WEB_PAYMENTS, "Length", None)).unwrap_or(8);
        let now = self.clock.now_utc();
        let totp = totp_v1(secret, now.timestamp(), validity, length).ok_or_else(|| {
            StationError::InvalidState {
                connector: None,
                reason: "the one-time password cannot be computed on this platform".to_owned(),
            }
        })?;
        let segment = |text: String| utf8_percent_encode(&text, SEGMENT).to_string();
        let mut url = template
            .replace(
                "{chargingstationid}",
                &segment(self.config.charge_point_id.clone()),
            )
            .replace("{evse}", &evse.to_string())
            .replace(
                "{roamingevseid}",
                &segment(
                    self.dm_text(WEB_PAYMENTS, "RoamingEvseId")
                        .unwrap_or_default(),
                ),
            )
            .replace("{totp}", &totp)
            .replace(
                "{version}",
                &segment(
                    self.dm_text(WEB_PAYMENTS, "TOTPVersion")
                        .unwrap_or_default(),
                ),
            );
        if !query.is_empty() {
            url.push(if url.contains('?') { '&' } else { '?' });
            url.push_str(&query.join("&"));
        }
        let lifetime = Duration::from_secs(u64::from(validity).saturating_mul(3));
        self.payment.web.insert(
            evse,
            WebRequest {
                url: url.clone(),
                limit,
                expires: time::now() + lifetime,
                expires_utc: now + chrono::Duration::seconds(i64::from(validity) * 3),
            },
        );
        self.payment.keep_web_request_for_hold(evse);
        self.arm_payment_timer();
        self.log(
            LogLevel::Info,
            format!("web payment URL for EVSE {evse}: {}", sanitize(&url)),
        );
        Ok(Outcome2::Response {
            payload: json!({ "url": url }),
        })
    }

    /// `NotifyWebPaymentStarted` (C25.FR.21/22/27): answered with an empty result; the EVSE
    /// (every EVSE for 0) holds local starts for `timeout` seconds.
    pub(super) fn on_notify_web_payment_started(&mut self, payload: &Value, reply: ReplyHandle) {
        if let Err(error) = reply.accept_value(json!({})) {
            self.log(
                LogLevel::Warn,
                format!("could not reply to {NOTIFY_WEB_PAYMENT_STARTED}: {error}"),
            );
        }
        let evse = payload
            .get("evseId")
            .and_then(Value::as_u64)
            .and_then(|id| u32::try_from(id).ok());
        let timeout = payload
            .get("timeout")
            .and_then(Value::as_i64)
            .and_then(|secs| u64::try_from(secs).ok())
            .unwrap_or(0)
            .min(MAX_HOLD_SECS);
        let targets: Vec<u32> = match evse {
            Some(0) => self.evses.iter().map(|e| e.id).collect(),
            Some(id) if self.evse(id).is_some() => vec![id],
            _ => {
                self.log(
                    LogLevel::Warn,
                    format!("{NOTIFY_WEB_PAYMENT_STARTED} names an unknown EVSE"),
                );
                return;
            }
        };
        let hold = Hold {
            until: time::now() + Duration::from_secs(timeout),
            until_utc: self.clock.now_utc()
                + chrono::Duration::seconds(i64::try_from(timeout).unwrap_or(0)),
        };
        for evse in targets {
            if timeout == 0 {
                self.payment.holds.remove(&evse);
            } else {
                self.payment.holds.insert(evse, hold);
                self.payment.keep_web_request_for_hold(evse);
                self.log(
                    LogLevel::Info,
                    format!("web payment started on EVSE {evse}: local starts wait {timeout} s"),
                );
            }
        }
        self.arm_payment_timer();
    }

    /// C25.FR.22: refuses a local start on an EVSE held for a web payment.
    pub(super) fn web_payment_hold(&self, evse: u32) -> Result<(), StationError> {
        if self
            .payment
            .holds
            .get(&evse)
            .is_some_and(|hold| hold.until > time::now())
        {
            return Err(StationError::InvalidState {
                connector: None,
                reason: format!("EVSE {evse} waits for a web payment (NotifyWebPaymentStarted)"),
            });
        }
        Ok(())
    }

    /// A `RequestStartTransaction` was accepted for `evse`: the web payment hold ends, and a
    /// `DirectPayment` token takes the limits of the QR code URL along (C25.FR.04-06).
    pub(super) fn payment_on_remote_start(&mut self, evse: u32, token: &IdTokenRef) {
        if self.payment.holds.remove(&evse).is_some() {
            self.log(
                LogLevel::Info,
                format!("web payment hold of EVSE {evse} ended by a remote start"),
            );
        }
        if is_direct_payment(token)
            && let Some(request) = self.payment.web.remove(&evse)
            && request.expires > time::now()
            && !request.limit.is_empty()
        {
            self.payment.start_limits.insert(
                evse,
                StartLimit {
                    token: token.id_token.clone(),
                    limit: request.limit,
                },
            );
        }
        self.arm_payment_timer();
    }

    fn arm_payment_timer(&mut self) {
        let next = self
            .payment
            .holds
            .values()
            .map(|hold| hold.until)
            .chain(self.payment.web.values().map(|request| request.expires))
            .min();
        match next {
            Some(at) => self.timers.set(
                TimerKey2::Payment,
                at.saturating_duration_since(time::now()),
            ),
            None => {
                self.timers.cancel(&TimerKey2::Payment);
            }
        }
    }

    /// A web payment hold or a QR code request expired.
    pub(super) fn on_payment_timer(&mut self) {
        let now = time::now();
        self.payment.holds.retain(|_, hold| hold.until > now);
        self.payment.web.retain(|_, request| request.expires > now);
        self.arm_payment_timer();
    }

    // ---- snapshot and state file --------------------------------------------------------

    /// Refreshes the payment part of the snapshot.
    pub(super) fn refresh_payment_view(&mut self) {
        let view = self.payment.view();
        if self.state.payment != view {
            self.state.payment = view;
        }
    }

    /// The payment state for the state file.
    pub(super) fn payment_persist(&self) -> PaymentPersist {
        PaymentPersist {
            sessions: self.payment.sessions.iter().cloned().collect(),
            settlements: self.payment.settlements.iter().cloned().collect(),
            vat: self.payment.vat.values().cloned().collect(),
        }
    }

    /// Takes back the persisted payment state; call it after the transactions and the queue
    /// are restored. A card payment whose authorization did not survive the restart is
    /// canceled (C19); one whose transaction is gone is forgotten.
    pub(super) fn payment_restore(&mut self, persisted: PaymentPersist) {
        if self.protocol() != Protocol::V21 {
            return;
        }
        let skip = persisted.sessions.len().saturating_sub(MAX_SESSIONS);
        let mut canceled = Vec::new();
        for session in persisted.sessions.into_iter().skip(skip) {
            match &session.transaction_id {
                None => canceled.push(session),
                Some(id)
                    if self.queue_has_messages_for(Some(id))
                        || self
                            .evses
                            .iter()
                            .any(|e| self.active_tx(e.id).is_some_and(|tx| tx.id.0 == *id)) =>
                {
                    self.payment.sessions.push_back(session);
                }
                Some(_) => {}
            }
        }
        let skip = persisted.settlements.len().saturating_sub(MAX_SETTLEMENTS);
        self.payment.settlements = persisted.settlements.into_iter().skip(skip).collect();
        for entry in persisted.vat {
            if entry.evse == 0 || self.evse(entry.evse).is_some() {
                self.payment.vat.insert(entry.evse, entry);
            }
        }
        for session in canceled {
            if session.authorized_by_csms {
                let request = self.settlement_request(&session, None, "Canceled", 0.0);
                if self.payment.settlements.len() >= MAX_SETTLEMENTS {
                    self.payment.settlements.pop_front();
                }
                self.payment
                    .settlements
                    .push_back(PendingSettlement { request });
            }
        }
    }
}
