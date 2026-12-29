//! OCPP 2.1 payment over the station's WebSocket: the integrated payment terminal (C17 to
//! C23), remote starts with a `DirectPayment` token (C24) and the dynamic QR code (C25).

use std::collections::BTreeMap;
use std::sync::Arc;

use chrono::{DateTime, Utc};
use kirby_ocpp_core::ocpp::Protocol;
use kirby_ocpp_core::ocpp::frame::Frame;
use kirby_ocpp_core::ocpp::v2::types::{IdTokenType, StopReason};
use kirby_ocpp_core::scenario::{Action, Action2, CancelToken, RunStatus, Scenario, run_scenario};
use kirby_ocpp_core::station2::{SettlementOutcome, totp_v1};
use kirby_ocpp_core::{
    Clock, Command2, ManualClock, Outcome2, Snapshot2, Station2, Station2Handle, StationConfig,
    StationError, SystemClock,
};
use kirby_ocpp_testkit::{MockCsms, Reply};
use serde_json::{Value, json};
use tokio::task::JoinHandle;
use tokio::time::timeout;

use super::station2_persistence::{config as persistent_config, store};
use super::station2_support::{STEP, calls_of, v201_csms, wait_booted, wait_snapshot};
use super::station2_transactions::{call, set_variables, stop, wait_queue_empty};
use super::station21::v21_csms;

const PAYMENT: &str = "PaymentCtrlr";
const WEB: &str = "WebPaymentsCtrlr";
const TARIFF: &str = "TariffCostCtrlr";
const TEMPLATE: &str = "https://pay.example.com/{chargingstationid}/{evse}/{totp}/{version}";

fn direct_payment() -> IdTokenType {
    IdTokenType::Other("DirectPayment".to_owned())
}

struct Session {
    csms: MockCsms,
    station: Station2Handle,
    task: JoinHandle<()>,
}

impl Session {
    async fn start() -> Self {
        Self::with_clock(Arc::new(SystemClock)).await
    }

    async fn with_clock(clock: Arc<dyn Clock>) -> Self {
        let csms = v21_csms().await;
        let mut config = StationConfig::new(csms.url())
            .with_connectors(2)
            .with_call_timeout_ms(2_000)
            .with_heartbeat_interval_secs(3600)
            .without_persistence();
        config.ws_ping_interval_secs = 0;
        Protocol::V21.token().clone_into(&mut config.ws_subprotocol);
        config.protocol = Protocol::V21;
        let (station, task) = Station2::spawn(config, clock);
        timeout(STEP, station.connect()).await.unwrap().unwrap();
        wait_booted(&station).await;
        Self {
            csms,
            station,
            task,
        }
    }

    async fn stop(self) {
        stop(&self.station, self.task).await;
        self.csms.shutdown().await;
    }

    async fn try_send(&self, command: Command2) -> Result<Outcome2, StationError> {
        timeout(STEP, self.station.send(command)).await.unwrap()
    }

    async fn send(&self, command: Command2) -> Outcome2 {
        self.try_send(command).await.unwrap()
    }

    async fn plug(&self, evse: u32) {
        self.send(Command2::PlugIn { evse }).await;
    }

    /// `PayByCard` on EVSE 1; returns the payload of its `Response`.
    async fn pay(&self, psp_ref: &str, settlement: SettlementOutcome) -> Value {
        self.pay_with(psp_ref, BTreeMap::new(), settlement).await
    }

    async fn pay_with(
        &self,
        psp_ref: &str,
        details: BTreeMap<String, String>,
        settlement: SettlementOutcome,
    ) -> Value {
        match self
            .send(Command2::PayByCard {
                evse: Some(1),
                psp_ref: Some(psp_ref.to_owned()),
                details,
                settlement,
            })
            .await
        {
            Outcome2::Response { payload } => payload,
            other => panic!("pay_by_card answered {other:?}"),
        }
    }

    async fn event(&self, mark: usize, predicate: impl Fn(&Value) -> bool + Send) -> Value {
        self.csms
            .wait_for_call_after(mark, "TransactionEvent", predicate, STEP)
            .await
            .unwrap()
    }

    async fn settlement(&self, mark: usize, psp_ref: &str) -> Value {
        let psp_ref = psp_ref.to_owned();
        self.csms
            .wait_for_call_after(
                mark,
                "NotifySettlement",
                move |p| p["pspRef"] == psp_ref,
                STEP,
            )
            .await
            .unwrap()
    }

    /// A heartbeat round trip: every CALL queued before it has reached the CSMS.
    async fn sync(&self) {
        self.send(Command2::Heartbeat).await;
    }

    async fn stop_tx(&self) {
        self.send(Command2::StopTransaction {
            evse: 1,
            reason: StopReason::Local,
        })
        .await;
    }

    /// Answers `Ended` events with `totalCost`, every other event with `{}`.
    fn central_cost(&self, total: f64) {
        self.csms.respond("TransactionEvent", move |p| {
            Reply::Result(if p["eventType"] == "Ended" {
                json!({"totalCost": total})
            } else {
                json!({})
            })
        });
    }
}

async fn enable_terminal(csms: &MockCsms, extra: &[(&str, &str, Option<&str>, &str)]) {
    let mut entries = vec![(PAYMENT, "Enabled", None, "true")];
    entries.extend_from_slice(extra);
    set_variables(csms, &entries).await;
}

async fn enable_local_cost(csms: &MockCsms) {
    set_variables(
        csms,
        &[
            (TARIFF, "Enabled", Some("Tariff"), "true"),
            (TARIFF, "Enabled", Some("Cost"), "true"),
        ],
    )
    .await;
    let answer = call(
        csms,
        "SetDefaultTariff",
        json!({"evseId": 0, "tariff": {
            "tariffId": "adhoc", "currency": "EUR",
            "energy": {"prices": [{"priceKwh": 1.0}], "taxRates": [{"type": "VAT", "tax": 20.0}]}
        }}),
    )
    .await;
    assert_eq!(answer["status"], "Accepted", "{answer}");
}

fn has_call(csms: &MockCsms, mark: usize, action: &str) -> bool {
    csms.calls_since(mark)
        .iter()
        .any(|call| call.action == action)
}

#[tokio::test]
async fn a_card_authorized_locally_carries_its_details_and_the_authorization_amount() {
    let session = Session::start().await;
    enable_terminal(
        &session.csms,
        &[
            (PAYMENT, "AuthorizationAmount", None, "25"),
            (PAYMENT, "PaymentDetails", None, "CardLast4Digits,CardBin"),
        ],
    )
    .await;
    let mark = session.csms.mark();
    session.plug(1).await;
    let details = BTreeMap::from([("CardLast4Digits".to_owned(), "1234".to_owned())]);
    let answer = session
        .pay_with("PSP-1", details, SettlementOutcome::Settled)
        .await;
    assert_eq!(answer["status"], "Accepted", "{answer}");
    assert_eq!(answer["psp_ref"], "PSP-1");
    assert_eq!(answer["evse"], 1);
    let started = session.event(mark, |p| p.get("idToken").is_some()).await;
    // C18.FR.06
    assert_eq!(
        started["idToken"],
        json!({"idToken": "PSP-1", "type": "DirectPayment", "additionalInfo": [
            {"additionalIdToken": "1234", "type": "CardLast4Digits"},
            {"additionalIdToken": "424242", "type": "CardBin"},
        ]})
    );
    assert_eq!(
        started["transactionInfo"]["transactionLimit"],
        json!({"maxCost": 25.0})
    );
    assert_eq!(
        answer["transaction_id"],
        started["transactionInfo"]["transactionId"]
    );
    // C18.FR.03: no Authorize without AuthorizeDirectPayment.
    assert!(!has_call(&session.csms, mark, "Authorize"));
    let snapshot = wait_snapshot(&session.station, "the payment session", |s| {
        s.payment.sessions.len() == 1
    })
    .await;
    let card = &snapshot.payment.sessions[0];
    assert_eq!(card.psp_ref, "PSP-1");
    assert_eq!(
        card.transaction_id.as_deref(),
        started["transactionInfo"]["transactionId"].as_str()
    );
    assert_eq!(
        snapshot.evses[0].transaction_limit.unwrap().max_cost,
        Some(25.0)
    );
    session.stop().await;
}

#[tokio::test]
async fn a_card_needs_the_csms_with_authorize_direct_payment() {
    let session = Session::start().await;
    enable_terminal(
        &session.csms,
        &[(PAYMENT, "AuthorizeDirectPayment", None, "true")],
    )
    .await;
    session.csms.respond("Authorize", |p| {
        let status = if p["idToken"]["idToken"] == "PSP-OK" {
            "Accepted"
        } else {
            "Invalid"
        };
        Reply::Result(json!({"idTokenInfo": {"status": status}}))
    });
    session.plug(1).await;
    // C18.FR.07: a refused card starts nothing and is released.
    let mark = session.csms.mark();
    let refused = session.pay("PSP-BAD", SettlementOutcome::Settled).await;
    assert_eq!(refused["status"], "Invalid", "{refused}");
    assert_eq!(refused["transaction_id"], Value::Null);
    assert_eq!(session.station.snapshot().payment.sessions.len(), 0);
    let authorize = calls_of(&session.csms, "Authorize");
    assert_eq!(
        authorize.last().unwrap()["idToken"],
        json!({"idToken": "PSP-BAD", "type": "DirectPayment", "additionalInfo": [
            {"additionalIdToken": "4242", "type": "CardLast4Digits"}
        ]})
    );
    // C18.FR.04/05
    let accepted = session.pay("PSP-OK", SettlementOutcome::Settled).await;
    assert_eq!(accepted["status"], "Accepted", "{accepted}");
    let started = session.event(mark, |p| p["eventType"] == "Started").await;
    assert_eq!(started["idToken"]["idToken"], "PSP-OK");
    session.sync().await;
    assert!(!has_call(&session.csms, mark, "NotifySettlement"));
    session.stop().await;
}

#[tokio::test]
async fn a_card_canceled_before_the_transaction_is_reported_when_the_csms_authorized_it() {
    let session = Session::start().await;
    enable_terminal(
        &session.csms,
        &[(PAYMENT, "AuthorizeDirectPayment", None, "true")],
    )
    .await;
    let mark = session.csms.mark();
    // No EV yet: the authorization waits for the start point.
    let answer = session.pay("PSP-C", SettlementOutcome::Settled).await;
    assert_eq!(answer["status"], "Accepted", "{answer}");
    assert_eq!(answer["transaction_id"], Value::Null);
    // C19.FR.01: the driver stops the session with the same card.
    session
        .send(Command2::PresentToken {
            evse: Some(1),
            id_token: "PSP-C".to_owned(),
            token_type: direct_payment(),
        })
        .await;
    let settlement = session.settlement(mark, "PSP-C").await;
    // C19.FR.02
    assert_eq!(settlement["status"], "Canceled");
    assert_eq!(settlement["settlementAmount"], 0.0);
    assert!(settlement.get("transactionId").is_none(), "{settlement}");
    assert!(settlement["settlementTime"].is_string());
    assert!(!has_call(&session.csms, mark, "TransactionEvent"));
    session.stop().await;
}

#[tokio::test]
async fn a_card_dropped_by_the_connection_timeout_is_not_reported_without_csms_authorization() {
    let session = Session::start().await;
    enable_terminal(&session.csms, &[]).await;
    set_variables(
        &session.csms,
        &[("TxCtrlr", "EVConnectionTimeOut", None, "1")],
    )
    .await;
    let mark = session.csms.mark();
    session.pay("PSP-T", SettlementOutcome::Settled).await;
    // The card waits for the EV first; the timeout then drops it.
    wait_snapshot(&session.station, "the open payment", |s| {
        s.payment.sessions.len() == 1
    })
    .await;
    wait_snapshot(&session.station, "the canceled payment", |s| {
        s.payment.sessions.is_empty()
    })
    .await;
    session.sync().await;
    assert!(!has_call(&session.csms, mark, "NotifySettlement"));
    session.stop().await;
}

#[tokio::test]
async fn a_transaction_without_cost_cancels_the_payment() {
    let session = Session::start().await;
    enable_terminal(&session.csms, &[]).await;
    // C20.FR.03: central cost answers totalCost 0.
    session.central_cost(0.0);
    let mark = session.csms.mark();
    session.plug(1).await;
    let answer = session.pay("PSP-Z", SettlementOutcome::Settled).await;
    session.stop_tx().await;
    let settlement = session.settlement(mark, "PSP-Z").await;
    // C20.FR.05
    assert_eq!(settlement["status"], "Canceled");
    assert_eq!(settlement["settlementAmount"], 0.0);
    assert_eq!(settlement["transactionId"], answer["transaction_id"]);
    session.stop().await;
}

#[tokio::test]
async fn a_local_cost_transaction_is_settled_with_receipt_and_vat_number() {
    let session = Session::start().await;
    enable_terminal(&session.csms, &[]).await;
    enable_local_cost(&session.csms).await;
    let company = json!({"name": "ACME", "address1": "Main 1", "city": "Utrecht", "country": "NL"});
    let echoed = company.clone();
    session.csms.respond("VatNumberValidation", move |p| {
        Reply::Result(json!({
            "vatNumber": p["vatNumber"], "evseId": p["evseId"], "status": "Accepted",
            "company": echoed.clone(),
        }))
    });
    // C18.FR.08
    let vat = session
        .send(Command2::ValidateVatNumber {
            vat_number: "NL123456789B01".to_owned(),
            evse: Some(1),
        })
        .await;
    assert!(
        matches!(&vat, Outcome2::Response { payload } if payload["status"] == "Accepted"),
        "{vat:?}"
    );
    let mark = session.csms.mark();
    session.plug(1).await;
    let answer = session.pay("PSP-L", SettlementOutcome::Settled).await;
    session
        .send(Command2::AdvanceMeter {
            evse: 1,
            wh_delta: 1_000,
        })
        .await;
    session.stop_tx().await;
    let ended = session.event(mark, |p| p["eventType"] == "Ended").await;
    let settlement = session.settlement(mark, "PSP-L").await;
    // C21.FR.01/02/04
    assert_eq!(settlement["status"], "Settled");
    assert_eq!(settlement["transactionId"], answer["transaction_id"]);
    assert_eq!(
        settlement["settlementAmount"],
        ended["costDetails"]["totalCost"]["total"]["inclTax"]
    );
    assert!(settlement["settlementAmount"].as_f64().unwrap() >= 1.2);
    let receipt = settlement["receiptId"].as_str().expect("a receipt id");
    assert_eq!(
        settlement["receiptUrl"],
        format!("https://receipts.example.com/{receipt}")
    );
    assert_eq!(settlement["vatNumber"], "NL123456789B01");
    assert_eq!(settlement["vatCompany"], company);
    let url = settlement["receiptUrl"].as_str().unwrap().to_owned();
    wait_snapshot(&session.station, "the receipt", |s| {
        s.payment.last_receipt_url.as_deref() == Some(url.as_str())
            && s.payment.sessions.is_empty()
            && s.payment.pending_settlements == 0
    })
    .await;
    session.stop().await;
}

#[tokio::test]
async fn central_cost_settlements_follow_the_terminal_and_the_receipt_settings() {
    let session = Session::start().await;
    enable_terminal(&session.csms, &[(PAYMENT, "ReceiptByCSMS", None, "true")]).await;
    session.central_cost(3.5);
    session.csms.respond("NotifySettlement", |_| {
        Reply::Result(json!({"receiptUrl": "https://csms.example.com/r/1"}))
    });
    session.plug(1).await;
    // C21.FR.03: the receipt comes from the CSMS.
    let mark = session.csms.mark();
    session.pay("PSP-A", SettlementOutcome::Settled).await;
    session.stop_tx().await;
    let settled = session.settlement(mark, "PSP-A").await;
    assert_eq!(settled["status"], "Settled");
    assert_eq!(settled["settlementAmount"], 3.5);
    assert!(settled.get("receiptId").is_none(), "{settled}");
    wait_snapshot(&session.station, "the CSMS receipt", |s| {
        s.payment.last_receipt_url.as_deref() == Some("https://csms.example.com/r/1")
    })
    .await;
    // C22.FR.01: a rejected settlement has no receipt, the VAT number included.
    set_variables(&session.csms, &[(PAYMENT, "ReceiptByCSMS", None, "false")]).await;
    session
        .send(Command2::ValidateVatNumber {
            vat_number: "NL123456789B01".to_owned(),
            evse: Some(1),
        })
        .await;
    let mark = session.csms.mark();
    session.pay("PSP-R", SettlementOutcome::Rejected).await;
    session.stop_tx().await;
    let rejected = session.settlement(mark, "PSP-R").await;
    assert_eq!(rejected["status"], "Rejected");
    assert_eq!(rejected["settlementAmount"], 3.5);
    assert!(rejected.get("receiptId").is_none() && rejected.get("receiptUrl").is_none());
    assert!(rejected.get("vatNumber").is_none(), "{rejected}");
    // C21.FR.06: the CSMS settles.
    set_variables(
        &session.csms,
        &[(PAYMENT, "SettlementByCSMS", None, "true")],
    )
    .await;
    let mark = session.csms.mark();
    session.pay("PSP-S", SettlementOutcome::Failed).await;
    session.stop_tx().await;
    session.event(mark, |p| p["eventType"] == "Ended").await;
    wait_snapshot(&session.station, "the session settled by the CSMS", |s| {
        s.payment.sessions.is_empty()
    })
    .await;
    session.sync().await;
    assert!(!has_call(&session.csms, mark, "NotifySettlement"));
    // The VAT number belonged to the rejected payment: the next receipt goes without it.
    set_variables(
        &session.csms,
        &[(PAYMENT, "SettlementByCSMS", None, "false")],
    )
    .await;
    let mark = session.csms.mark();
    session.pay("PSP-V", SettlementOutcome::Settled).await;
    session.stop_tx().await;
    let settled = session.settlement(mark, "PSP-V").await;
    assert_eq!(settled["status"], "Settled");
    assert!(settled.get("receiptId").is_some(), "{settled}");
    assert!(settled.get("vatNumber").is_none(), "{settled}");
    session.stop().await;
}

#[tokio::test]
async fn the_authorization_grows_on_top_of_a_higher_csms_limit_without_lowering_it() {
    let session = Session::start().await;
    enable_terminal(
        &session.csms,
        &[
            (PAYMENT, "AuthorizationAmount", None, "1"),
            (PAYMENT, "IncrementalAuthorizationAmount", None, "2"),
            (PAYMENT, "IncrementalAuthorizationThreshold", None, "0.5"),
        ],
    )
    .await;
    enable_local_cost(&session.csms).await;
    // The CSMS allows more than the card authorization.
    session.csms.respond("TransactionEvent", |p| {
        Reply::Result(if p["eventType"] == "Started" {
            json!({"transactionLimit": {"maxCost": 10.0}})
        } else {
            json!({})
        })
    });
    let mark = session.csms.mark();
    session.plug(1).await;
    session.pay("PSP-H", SettlementOutcome::Settled).await;
    wait_snapshot(&session.station, "the CSMS limit", |s| {
        s.evses[0]
            .transaction_limit
            .is_some_and(|limit| limit.max_cost == Some(10.0))
    })
    .await;
    session
        .send(Command2::AdvanceMeter {
            evse: 1,
            wh_delta: 500,
        })
        .await;
    wait_snapshot(&session.station, "the raised authorization", |s| {
        s.payment
            .sessions
            .first()
            .is_some_and(|card| (card.authorized_amount - 3.0).abs() < 1e-9)
    })
    .await;
    session.sync().await;
    // C23.FR.02: the limit only grows; 10 already covers the new authorization.
    let lowered = session.csms.calls_since(mark).into_iter().any(|call| {
        call.action == "TransactionEvent"
            && call.payload["transactionInfo"]["transactionLimit"]["maxCost"] == 3.0
    });
    assert!(!lowered, "a LimitSet event lowered the CSMS limit");
    assert_eq!(
        session.station.snapshot().evses[0]
            .transaction_limit
            .unwrap()
            .max_cost,
        Some(10.0)
    );
    session.stop().await;
}

#[tokio::test]
async fn the_authorization_grows_before_the_cost_reaches_it() {
    let session = Session::start().await;
    enable_terminal(
        &session.csms,
        &[
            (PAYMENT, "AuthorizationAmount", None, "1"),
            (PAYMENT, "IncrementalAuthorizationAmount", None, "2"),
            (PAYMENT, "IncrementalAuthorizationThreshold", None, "0.5"),
        ],
    )
    .await;
    enable_local_cost(&session.csms).await;
    let mark = session.csms.mark();
    session.plug(1).await;
    session.pay("PSP-I", SettlementOutcome::Settled).await;
    let started = session.event(mark, |p| p["eventType"] == "Started").await;
    assert_eq!(
        started["transactionInfo"]["transactionLimit"]["maxCost"],
        1.0
    );
    // 500 Wh at 1.20 per kWh including tax: 0.60, past 1 - 0.5.
    session
        .send(Command2::AdvanceMeter {
            evse: 1,
            wh_delta: 500,
        })
        .await;
    // C23.FR.02
    let raised = session
        .event(mark, |p| p["triggerReason"] == "LimitSet")
        .await;
    assert_eq!(
        raised["transactionInfo"]["transactionLimit"],
        json!({"maxCost": 3.0})
    );
    let snapshot = wait_snapshot(&session.station, "the raised authorization", |s| {
        s.payment
            .sessions
            .first()
            .is_some_and(|card| (card.authorized_amount - 3.0).abs() < 1e-9)
    })
    .await;
    assert_eq!(snapshot.evses[0].limit_reached, None);
    session.stop().await;
}

#[tokio::test]
async fn the_qr_code_url_and_its_limits_reach_a_direct_payment_remote_start() {
    let at = DateTime::<Utc>::from_timestamp(1_700_000_000, 0).unwrap();
    let session = Session::with_clock(Arc::new(ManualClock::new(at))).await;
    set_variables(
        &session.csms,
        &[
            (WEB, "Enabled", None, "true"),
            (WEB, "URLTemplate", None, TEMPLATE),
            (WEB, "SharedSecret", None, "mysharedsecret"),
        ],
    )
    .await;
    let id = session.station.snapshot().charge_point_id;
    let outcome = session
        .send(Command2::WebPaymentUrl {
            evse: 1,
            max_energy_wh: Some(20_000.0),
            max_time_s: Some(300),
            max_cost: None,
        })
        .await;
    let Outcome2::Response { payload } = outcome else {
        panic!("web_payment_url answered {outcome:?}");
    };
    // C25.FR.50-56: the reference TOTP of part 2.
    assert_eq!(
        payload["url"],
        format!("https://pay.example.com/{id}/1/Mrc351Gu/v1?maxenergy=20000&maxtime=300")
    );
    assert_eq!(
        totp_v1("mysharedsecret", 1_700_000_000, 30, 8).as_deref(),
        Some("Mrc351Gu")
    );
    let snapshot = session.station.snapshot();
    assert_eq!(
        snapshot.payment.web_payments[0].url.as_ref(),
        payload["url"].as_str().map(str::to_owned).as_ref()
    );
    // C24, C25.FR.23: the CSMS starts with the card details; no Authorize without
    // AuthorizeDirectPayment.
    let mark = session.csms.mark();
    session.plug(1).await;
    let token = json!({"idToken": "PSP-R", "type": "DirectPayment", "additionalInfo": [
        {"additionalIdToken": "5678", "type": "CardLast4Digits"}
    ]});
    let answer = call(
        &session.csms,
        "RequestStartTransaction",
        json!({"evseId": 1, "remoteStartId": 7, "idToken": token}),
    )
    .await;
    assert_eq!(answer["status"], "Accepted", "{answer}");
    let event = session.event(mark, |p| p.get("idToken").is_some()).await;
    assert_eq!(event["idToken"], token);
    // C25.FR.04/05
    assert_eq!(
        event["transactionInfo"]["transactionLimit"],
        json!({"maxEnergy": 20000.0, "maxTime": 300})
    );
    assert!(!has_call(&session.csms, mark, "Authorize"));
    wait_snapshot(&session.station, "the used QR code", |s| {
        s.payment.web_payments.is_empty()
    })
    .await;
    session.stop().await;
}

#[tokio::test]
async fn a_web_payment_confirms_a_matching_csms_limit_once() {
    let session = Session::start().await;
    set_variables(
        &session.csms,
        &[
            (WEB, "Enabled", None, "true"),
            (WEB, "URLTemplate", None, TEMPLATE),
        ],
    )
    .await;
    session
        .send(Command2::WebPaymentUrl {
            evse: 1,
            max_energy_wh: None,
            max_time_s: Some(300),
            max_cost: Some(50.0),
        })
        .await;
    // C25.FR.24/25: the CSMS sets the same cost limit as the driver. Repeat it
    // on the charging update to check that the station confirms it only once.
    session.csms.respond("TransactionEvent", |event| {
        Reply::Result(if event["eventType"] == "Started" {
            json!({"idTokenInfo": {"status": "Accepted"}, "transactionLimit": {"maxCost": 50}})
        } else if event["triggerReason"] == "ChargingStateChanged" {
            json!({"transactionLimit": {"maxCost": 50}})
        } else {
            json!({})
        })
    });
    session.plug(1).await;
    let answer = call(
        &session.csms,
        "RequestStartTransaction",
        json!({"evseId": 1, "remoteStartId": 8, "idToken": {
            "idToken": "PSP-WEB", "type": "DirectPayment"
        }}),
    )
    .await;
    assert_eq!(answer["status"], "Accepted", "{answer}");
    let started = session.event(0, |p| p["eventType"] == "Started").await;
    assert_eq!(
        started["transactionInfo"]["transactionLimit"],
        json!({"maxTime": 300, "maxCost": 50.0})
    );
    session
        .event(0, |p| p["triggerReason"] == "ChargingStateChanged")
        .await;
    wait_queue_empty(&session.station).await;
    let events = calls_of(&session.csms, "TransactionEvent");
    let confirmations: Vec<_> = events
        .iter()
        .filter(|p| p["triggerReason"] == "LimitSet")
        .collect();
    assert_eq!(confirmations.len(), 1, "{events:?}");
    let confirmed = confirmations[0];
    assert_eq!(confirmed["eventType"], "Updated");
    assert_eq!(
        confirmed["transactionInfo"]["transactionId"],
        started["transactionInfo"]["transactionId"]
    );
    assert_eq!(
        confirmed["transactionInfo"]["transactionLimit"],
        json!({"maxCost": 50.0})
    );
    session.stop().await;
}

#[tokio::test]
async fn the_qr_code_needs_its_settings() {
    let session = Session::start().await;
    let url = |max_cost| Command2::WebPaymentUrl {
        evse: 1,
        max_energy_wh: None,
        max_time_s: None,
        max_cost,
    };
    let error = session.try_send(url(None)).await.unwrap_err();
    assert!(
        error.to_string().contains("WebPaymentsCtrlr.Enabled"),
        "{error}"
    );
    set_variables(&session.csms, &[(WEB, "Enabled", None, "true")]).await;
    let error = session.try_send(url(None)).await.unwrap_err();
    assert!(error.to_string().contains("URLTemplate"), "{error}");
    set_variables(
        &session.csms,
        &[
            (
                WEB,
                "URLTemplate",
                None,
                "https://pay.example.com/{roamingevseid}/{totp}/{version}?lang=en",
            ),
            (WEB, "URLParameters", None, "maxtime"),
            (WEB, "RoamingEvseId", None, "NL*ABC*E1"),
            (WEB, "Length", None, "12"),
        ],
    )
    .await;
    let error = session.try_send(url(Some(5.0))).await.unwrap_err();
    assert!(error.to_string().contains("maxcost"), "{error}");
    // The generated shared secret works without configuration.
    let Outcome2::Response { payload } = session.send(url(None)).await else {
        panic!("no URL");
    };
    let text = payload["url"].as_str().unwrap();
    let rest = text
        .strip_prefix("https://pay.example.com/NL*ABC*E1/")
        .unwrap_or_else(|| panic!("{text}"));
    let (totp, tail) = rest.split_once('/').unwrap();
    assert_eq!(totp.len(), 12, "{text}");
    assert_eq!(tail, "v1?lang=en");
    // C25.FR.50: the secret is write-only.
    let answer = call(
        &session.csms,
        "GetVariables",
        json!({"getVariableData": [{"component": {"name": WEB}, "variable": {"name": "SharedSecret"}}]}),
    )
    .await;
    assert_eq!(
        answer["getVariableResult"][0]["attributeStatus"],
        "Rejected"
    );
    let view = session
        .station
        .snapshot()
        .variables
        .into_iter()
        .find(|v| v.component == WEB && v.variable == "SharedSecret")
        .expect("listed");
    assert_eq!(view.value, None);
    session.stop().await;
}

#[tokio::test]
async fn a_web_payment_holds_local_starts_until_a_remote_start_or_its_timeout() {
    let session = Session::start().await;
    enable_terminal(&session.csms, &[]).await;
    let answer = call(
        &session.csms,
        "NotifyWebPaymentStarted",
        json!({"evseId": 1, "timeout": 60}),
    )
    .await;
    // C25.FR.27
    assert_eq!(answer, json!({}));
    let snapshot = session.station.snapshot();
    assert_eq!(snapshot.payment.web_payments.len(), 1);
    assert!(snapshot.payment.web_payments[0].held_until.is_some());
    // C25.FR.22
    let error = session
        .try_send(Command2::PresentToken {
            evse: Some(1),
            id_token: "TAG".to_owned(),
            token_type: IdTokenType::Iso14443,
        })
        .await
        .unwrap_err();
    assert!(error.to_string().contains("web payment"), "{error}");
    let error = session
        .try_send(Command2::PayByCard {
            evse: Some(1),
            psp_ref: None,
            details: BTreeMap::new(),
            settlement: SettlementOutcome::Settled,
        })
        .await
        .unwrap_err();
    assert!(error.to_string().contains("web payment"), "{error}");
    let answer = call(
        &session.csms,
        "RequestStartTransaction",
        json!({"evseId": 1, "remoteStartId": 1, "idToken": {"idToken": "PSP-W", "type": "DirectPayment"}}),
    )
    .await;
    assert_eq!(answer["status"], "Accepted");
    wait_snapshot(&session.station, "the hold ended", |s| {
        s.payment.web_payments.is_empty()
    })
    .await;
    // The hold also ends by itself.
    call(
        &session.csms,
        "NotifyWebPaymentStarted",
        json!({"evseId": 2, "timeout": 1}),
    )
    .await;
    wait_snapshot(&session.station, "the hold expired", |s| {
        s.payment.web_payments.is_empty()
    })
    .await;
    session
        .send(Command2::PresentToken {
            evse: Some(2),
            id_token: "TAG".to_owned(),
            token_type: IdTokenType::Iso14443,
        })
        .await;
    session.stop().await;
}

#[tokio::test]
async fn a_web_payment_hold_keeps_the_qr_code_limits_for_its_whole_timeout() {
    let session = Session::start().await;
    set_variables(
        &session.csms,
        &[
            (WEB, "Enabled", None, "true"),
            (WEB, "URLTemplate", None, TEMPLATE),
        ],
    )
    .await;
    session
        .send(Command2::WebPaymentUrl {
            evse: 1,
            max_energy_wh: None,
            max_time_s: Some(300),
            max_cost: None,
        })
        .await;
    let first = session.station.snapshot().payment.web_payments[0].clone();
    let valid_until = first.url_valid_until.expect("the URL validity");
    // The driver takes longer than three validity periods (90 s) to pay.
    call(
        &session.csms,
        "NotifyWebPaymentStarted",
        json!({"evseId": 1, "timeout": 600}),
    )
    .await;
    let held = session.station.snapshot().payment.web_payments[0].clone();
    let held_until = held.held_until.expect("the hold");
    assert!(held_until > valid_until);
    // C25.FR.04-06: the limits stay with the EVSE while the payment is on.
    assert!(
        held.url_valid_until
            .is_some_and(|until| until >= held_until),
        "{held:?}"
    );
    session.stop().await;
}

#[tokio::test]
async fn a_held_evse_is_skipped_when_the_station_picks_one() {
    let session = Session::start().await;
    enable_terminal(&session.csms, &[]).await;
    call(
        &session.csms,
        "NotifyWebPaymentStarted",
        json!({"evseId": 1, "timeout": 60}),
    )
    .await;
    let answer = match session
        .send(Command2::PayByCard {
            evse: None,
            psp_ref: Some("PSP-2".to_owned()),
            details: BTreeMap::new(),
            settlement: SettlementOutcome::Settled,
        })
        .await
    {
        Outcome2::Response { payload } => payload,
        other => panic!("pay_by_card answered {other:?}"),
    };
    assert_eq!(answer["status"], "Accepted", "{answer}");
    assert_eq!(answer["evse"], 2, "{answer}");
    session.stop().await;
}

#[tokio::test]
async fn a_web_payment_hold_also_applies_with_a_master_pass_group() {
    let session = Session::start().await;
    set_variables(
        &session.csms,
        &[("AuthCtrlr", "MasterPassGroupId", None, "MASTER")],
    )
    .await;
    call(
        &session.csms,
        "NotifyWebPaymentStarted",
        json!({"evseId": 1, "timeout": 60}),
    )
    .await;
    let error = session
        .try_send(Command2::PresentToken {
            evse: Some(1),
            id_token: "TAG".to_owned(),
            token_type: IdTokenType::Iso14443,
        })
        .await
        .unwrap_err();
    // C25.FR.22
    assert!(error.to_string().contains("web payment"), "{error}");
    session.stop().await;
}

#[tokio::test]
async fn authorize_direct_payment_asks_the_csms_even_without_auth_ctrlr() {
    let session = Session::start().await;
    set_variables(&session.csms, &[("AuthCtrlr", "Enabled", None, "false")]).await;
    enable_terminal(
        &session.csms,
        &[(PAYMENT, "AuthorizeDirectPayment", None, "true")],
    )
    .await;
    session.csms.respond("Authorize", |_| {
        Reply::Result(json!({"idTokenInfo": {"status": "Blocked"}}))
    });
    session.plug(1).await;
    let mark = session.csms.mark();
    let answer = session.pay("PSP-N", SettlementOutcome::Settled).await;
    // C18.FR.04/07
    assert_eq!(answer["status"], "Blocked", "{answer}");
    let authorize = session
        .csms
        .wait_for_call_after(mark, "Authorize", |_| true, STEP)
        .await
        .unwrap();
    assert_eq!(authorize["idToken"]["idToken"], "PSP-N");
    assert_eq!(session.station.snapshot().payment.sessions.len(), 0);
    session.stop().await;
}

#[tokio::test]
async fn a_locked_secrets_file_keeps_the_shared_secret_unset() {
    let dir = tempfile::tempdir().unwrap();
    let csms = v21_csms().await;
    let mut config = persistent_config(&csms, dir.path());
    Protocol::V21.token().clone_into(&mut config.ws_subprotocol);
    config.protocol = Protocol::V21;
    // A secrets file of a newer release: unreadable here and never overwritten.
    let secrets_path = store(dir.path()).secrets_path();
    let newer = format!(
        r#"{{"version": {}, "web_payment_shared_secret": "the-csms-secret"}}"#,
        kirby_ocpp_core::store::STORE2_VERSION + 1
    );
    std::fs::write(&secrets_path, &newer).unwrap();
    let (station, task) = Station2::spawn(config, Arc::new(SystemClock));
    timeout(STEP, station.connect()).await.unwrap().unwrap();
    wait_booted(&station).await;
    set_variables(
        &csms,
        &[
            (WEB, "Enabled", None, "true"),
            (WEB, "URLTemplate", None, TEMPLATE),
        ],
    )
    .await;
    let error = timeout(
        STEP,
        station.send(Command2::WebPaymentUrl {
            evse: 1,
            max_energy_wh: None,
            max_time_s: None,
            max_cost: None,
        }),
    )
    .await
    .unwrap()
    .unwrap_err();
    // A made-up secret would give URLs the CSMS rejects (C25.FR.08).
    assert!(error.to_string().contains("SharedSecret"), "{error}");
    stop(&station, task).await;
    assert_eq!(std::fs::read_to_string(&secrets_path).unwrap(), newer);
    csms.shutdown().await;
}

#[tokio::test]
async fn payment_is_an_ocpp_2_1_feature() {
    let session = Session::start().await;
    let error = session
        .try_send(Command2::PayByCard {
            evse: None,
            psp_ref: None,
            details: BTreeMap::new(),
            settlement: SettlementOutcome::Settled,
        })
        .await
        .unwrap_err();
    assert!(
        error.to_string().contains("PaymentCtrlr.Enabled"),
        "{error}"
    );
    enable_terminal(&session.csms, &[]).await;
    let error = session
        .try_send(Command2::PayByCard {
            evse: Some(1),
            psp_ref: None,
            details: BTreeMap::from([("Pin".to_owned(), "1".to_owned())]),
            settlement: SettlementOutcome::Settled,
        })
        .await
        .unwrap_err();
    assert!(
        error.to_string().contains("unknown payment detail"),
        "{error}"
    );
    session.stop().await;

    let csms = v201_csms().await;
    let mut config = StationConfig::new(csms.url()).without_persistence();
    config.ws_ping_interval_secs = 0;
    Protocol::V201
        .token()
        .clone_into(&mut config.ws_subprotocol);
    config.protocol = Protocol::V201;
    let (station, task) = Station2::spawn(config, Arc::new(SystemClock));
    timeout(STEP, station.connect()).await.unwrap().unwrap();
    wait_booted(&station).await;
    let answer = call(
        &csms,
        "GetVariables",
        json!({"getVariableData": [{"component": {"name": PAYMENT}, "variable": {"name": "Enabled"}}]}),
    )
    .await;
    assert_eq!(
        answer["getVariableResult"][0]["attributeStatus"],
        "UnknownComponent"
    );
    let reply = csms
        .send_call(
            "NotifyWebPaymentStarted",
            json!({"evseId": 1, "timeout": 5}),
        )
        .await
        .unwrap();
    assert!(matches!(reply, Frame::CallError { .. }), "{reply:?}");
    for command in [
        Command2::ValidateVatNumber {
            vat_number: "NL1".to_owned(),
            evse: None,
        },
        Command2::WebPaymentUrl {
            evse: 1,
            max_energy_wh: None,
            max_time_s: None,
            max_cost: None,
        },
    ] {
        let error = timeout(STEP, station.send(command))
            .await
            .unwrap()
            .unwrap_err();
        assert!(error.to_string().contains("OCPP 2.1"), "{error}");
    }
    let snapshot: Snapshot2 = station.snapshot();
    assert!(!snapshot.variables.iter().any(|v| v.component == WEB));
    stop(&station, task).await;
    csms.shutdown().await;
}

#[tokio::test]
async fn a_prepaid_token_without_credit_is_refused_and_not_cached() {
    let session = Session::start().await;
    let now = Utc::now().to_rfc3339();
    session.csms.respond("Authorize", move |_| {
        Reply::Result(json!({"idTokenInfo": {"status": "NoCredit", "cacheExpiryDateTime": now}}))
    });
    session.plug(1).await;
    for _ in 0..2 {
        let outcome = session
            .send(Command2::PresentToken {
                evse: Some(1),
                id_token: "PREPAID".to_owned(),
                token_type: IdTokenType::Iso14443,
            })
            .await;
        // C17.FR.05
        assert!(
            matches!(&outcome, Outcome2::Authorized { status, .. } if status == "NoCredit"),
            "{outcome:?}"
        );
    }
    // C17.FR.03: the answer expires at once, so the second presentation asks again.
    assert_eq!(calls_of(&session.csms, "Authorize").len(), 2);
    session.stop().await;
}

fn parse(version: &str, steps: &str) -> Result<Scenario, String> {
    Scenario::from_toml(&format!(
        "name = \"t\"\nocpp_version = \"{version}\"\n{steps}"
    ))
    .map_err(|e| e.to_string())
}

#[test]
fn the_payment_steps_belong_to_the_2_1_grammar() {
    let steps = "[[steps]]\naction = \"pay_by_card\"\nevse = 1\npsp_ref = \"P\"\ndetails = { CardBin = \"123456\" }\nsettlement = \"Rejected\"\ncapture = { tx = \"/transaction_id\" }\n\
        [[steps]]\naction = \"validate_vat_number\"\nvat_number = \"NL1\"\n\
        [[steps]]\naction = \"web_payment_url\"\nevse = 2\nmax_energy_wh = 20000\nmax_cost = 12.5\ncapture = { url = \"/url\" }\n";
    let scenario = parse("2.1", steps).expect("a 2.1 file takes the payment steps");
    let actions: Vec<&Action2> = scenario
        .steps
        .iter()
        .map(|step| match &step.action {
            Action::V201(action) => &**action,
            other => panic!("not a 2.x step: {other:?}"),
        })
        .collect();
    assert!(matches!(
        actions[0],
        Action2::PayByCard { evse: Some(1), settlement: Some(SettlementOutcome::Rejected), details, .. }
            if details["CardBin"] == "123456"
    ));
    assert!(matches!(
        actions[2],
        Action2::WebPaymentUrl { evse: 2, max_energy_wh: Some(e), max_time_s: None, max_cost: Some(c) }
            if (*e - 20_000.0).abs() < 1e-9 && (*c - 12.5).abs() < 1e-9
    ));
    for name in ["pay_by_card", "validate_vat_number", "web_payment_url"] {
        let error = parse(
            "2.0.1",
            &format!("[[steps]]\naction = \"{name}\"\nevse = 1\n"),
        )
        .expect_err("2.1 only");
        assert!(error.contains("not available for OCPP 2.0.1"), "{error}");
    }
    let error = parse("2.0.1", "[[steps]]\naction = \"pay_by_crad\"\n").expect_err("unknown");
    assert!(!error.contains("pay_by_card"), "{error}");
    for (body, needle) in [
        (
            "action = \"pay_by_card\"\ndetails = { Pin = \"1\" }",
            "unknown payment detail",
        ),
        (
            "action = \"pay_by_card\"\nsettlement = \"Later\"",
            "unknown variant",
        ),
        (
            "action = \"web_payment_url\"\nevse = 0",
            "`evse` must be 1 or more",
        ),
        (
            "action = \"web_payment_url\"\nevse = 1\nmax_time_s = 0",
            "`max_time_s`",
        ),
        (
            "action = \"validate_vat_number\"\nvat_number = \"\"",
            "`vat_number`",
        ),
    ] {
        let error = parse("2.1", &format!("[[steps]]\n{body}\n")).expect_err(body);
        assert!(error.contains(needle), "{body}: {error}");
    }
}

#[tokio::test]
async fn a_2_1_scenario_pays_by_card_and_captures_the_qr_code_url() {
    let session = Session::start().await;
    let scenario = parse(
        "2.1",
        r#"
[[steps]]
action = "set_variable"
component = "PaymentCtrlr"
variable = "Enabled"
value = true

[[steps]]
action = "set_variable"
component = "WebPaymentsCtrlr"
variable = "Enabled"
value = true

[[steps]]
action = "set_variable"
component = "WebPaymentsCtrlr"
variable = "URLTemplate"
value = "https://pay.example.com/{evse}/{totp}/{version}"

[[steps]]
action = "web_payment_url"
evse = 1
max_time_s = 300
capture = { url = "/url" }

[[steps]]
action = "plug"
evse = 1

[[steps]]
action = "pay_by_card"
evse = 1
psp_ref = "PSP-SCN"
details = { CardLast4Digits = "9999" }
capture = { tx = "/transaction_id" }

[[steps]]
action = "validate_vat_number"
vat_number = "NL123456789B01"
evse = 1
expect = { status = "Accepted" }

[[steps]]
action = "data_transfer"
vendor_id = "${url}"
message_id = "${tx}"
"#,
    )
    .expect("a valid 2.1 scenario");
    let report = timeout(
        STEP,
        run_scenario(&session.station, &scenario, &CancelToken::new(), None),
    )
    .await
    .unwrap();
    assert_eq!(report.status, RunStatus::Passed, "{report:#?}");
    let transfer = calls_of(&session.csms, "DataTransfer").pop().unwrap();
    let url = transfer["vendorId"].as_str().unwrap();
    assert!(url.starts_with("https://pay.example.com/1/"), "{url}");
    assert!(url.ends_with("/v1?maxtime=300"), "{url}");
    let started = calls_of(&session.csms, "TransactionEvent")
        .into_iter()
        .find(|event| event["eventType"] == "Started")
        .unwrap();
    assert_eq!(
        transfer["messageId"],
        started["transactionInfo"]["transactionId"]
    );
    assert_eq!(
        started["idToken"]["additionalInfo"][0]["additionalIdToken"],
        "9999"
    );
    session.stop().await;
}

#[tokio::test]
async fn settlements_wait_offline_and_survive_a_restart_with_the_shared_secret() {
    let dir = tempfile::tempdir().unwrap();
    let csms = v21_csms().await;
    let spawn = |csms: &MockCsms| {
        let mut config = persistent_config(csms, dir.path());
        Protocol::V21.token().clone_into(&mut config.ws_subprotocol);
        config.protocol = Protocol::V21;
        Station2::spawn(config, Arc::new(SystemClock))
    };
    let (station, task) = spawn(&csms);
    timeout(STEP, station.connect()).await.unwrap().unwrap();
    wait_booted(&station).await;
    enable_terminal(&csms, &[]).await;
    csms.respond("TransactionEvent", |p| {
        Reply::Result(if p["eventType"] == "Ended" {
            json!({"totalCost": 1.5})
        } else {
            json!({})
        })
    });
    // The CSMS drops the connection instead of answering.
    csms.respond("NotifySettlement", |_| Reply::Close);
    let mark = csms.mark();
    timeout(STEP, station.send(Command2::PlugIn { evse: 1 }))
        .await
        .unwrap()
        .unwrap();
    timeout(
        STEP,
        station.send(Command2::PayByCard {
            evse: Some(1),
            psp_ref: Some("PSP-P".to_owned()),
            details: BTreeMap::new(),
            settlement: SettlementOutcome::Settled,
        }),
    )
    .await
    .unwrap()
    .unwrap();
    timeout(
        STEP,
        station.send(Command2::StopTransaction {
            evse: 1,
            reason: StopReason::Local,
        }),
    )
    .await
    .unwrap()
    .unwrap();
    csms.wait_for_call_after(mark, "NotifySettlement", |_| true, STEP)
        .await
        .unwrap();
    wait_snapshot(&station, "the kept settlement", |s| {
        s.payment.pending_settlements == 1
    })
    .await;
    stop(&station, task).await;
    let state = std::fs::read_to_string(store(dir.path()).path()).unwrap();
    assert!(
        state.contains("PSP-P"),
        "the settlement is in the state file"
    );
    let secrets: Value =
        serde_json::from_str(&std::fs::read_to_string(store(dir.path()).secrets_path()).unwrap())
            .unwrap();
    let secret = secrets["web_payment_shared_secret"]
        .as_str()
        .expect("a generated shared secret");
    assert_eq!(secret.len(), 32);
    assert!(
        !state.contains(secret),
        "the secret stays out of the state file"
    );

    csms.respond("NotifySettlement", |_| Reply::Result(json!({})));
    let mark = csms.mark();
    let (station, task) = spawn(&csms);
    timeout(STEP, station.connect()).await.unwrap().unwrap();
    let settlement = csms
        .wait_for_call_after(mark, "NotifySettlement", |p| p["pspRef"] == "PSP-P", STEP)
        .await
        .unwrap();
    assert_eq!(settlement["status"], "Settled");
    assert_eq!(settlement["settlementAmount"], 1.5);
    wait_snapshot(&station, "the delivered settlement", |s| {
        s.payment.pending_settlements == 0
    })
    .await;
    stop(&station, task).await;
    let secrets: Value =
        serde_json::from_str(&std::fs::read_to_string(store(dir.path()).secrets_path()).unwrap())
            .unwrap();
    assert_eq!(secrets["web_payment_shared_secret"], secret);
    csms.shutdown().await;
}

/// A restart ends the stored card transaction with `PowerLoss`: its payment is settled with
/// the last cost the CSMS sent, as without the restart.
#[tokio::test]
async fn a_card_transaction_ended_by_a_restart_settles_its_last_cost() {
    let dir = tempfile::tempdir().unwrap();
    let csms = v21_csms().await;
    csms.respond("NotifySettlement", |_| Reply::Result(json!({})));
    let spawn = |csms: &MockCsms| {
        let mut config = persistent_config(csms, dir.path());
        Protocol::V21.token().clone_into(&mut config.ws_subprotocol);
        config.protocol = Protocol::V21;
        Station2::spawn(config, Arc::new(SystemClock))
    };
    let (station, task) = spawn(&csms);
    timeout(STEP, station.connect()).await.unwrap().unwrap();
    wait_booted(&station).await;
    enable_terminal(&csms, &[]).await;
    timeout(STEP, station.send(Command2::PlugIn { evse: 1 }))
        .await
        .unwrap()
        .unwrap();
    let answer = match timeout(
        STEP,
        station.send(Command2::PayByCard {
            evse: Some(1),
            psp_ref: Some("PSP-L".to_owned()),
            details: BTreeMap::new(),
            settlement: SettlementOutcome::Settled,
        }),
    )
    .await
    .unwrap()
    .unwrap()
    {
        Outcome2::Response { payload } => payload,
        other => panic!("pay_by_card answered {other:?}"),
    };
    let tx = answer["transaction_id"].clone();
    let reply = call(
        &csms,
        "CostUpdated",
        json!({"transactionId": tx, "totalCost": 2.5}),
    )
    .await;
    assert_eq!(reply, json!({}));
    wait_snapshot(&station, "the CSMS cost", |s| {
        s.evse(1).and_then(|e| e.total_cost) == Some(2.5)
    })
    .await;
    stop(&station, task).await;

    // The CSMS answers the Ended event without a total cost.
    let mark = csms.mark();
    let (station, task) = spawn(&csms);
    timeout(STEP, station.connect()).await.unwrap().unwrap();
    let ended = csms
        .wait_for_call_after(
            mark,
            "TransactionEvent",
            |p| p["eventType"] == "Ended",
            STEP,
        )
        .await
        .unwrap();
    assert_eq!(ended["transactionInfo"]["stoppedReason"], "PowerLoss");
    let settlement = csms
        .wait_for_call_after(mark, "NotifySettlement", |p| p["pspRef"] == "PSP-L", STEP)
        .await
        .unwrap();
    assert_eq!(settlement["status"], "Settled", "{settlement}");
    assert_eq!(settlement["settlementAmount"], 2.5, "{settlement}");
    assert_eq!(settlement["transactionId"], tx);
    stop(&station, task).await;
    csms.shutdown().await;
}

/// The stored card transaction of an EVSE the restarted station no longer has still ends
/// with `PowerLoss`, and its payment is still settled.
#[tokio::test]
async fn a_card_transaction_of_a_removed_evse_is_settled_after_a_restart() {
    let dir = tempfile::tempdir().unwrap();
    let csms = v21_csms().await;
    csms.respond("NotifySettlement", |_| Reply::Result(json!({})));
    let spawn = |csms: &MockCsms, connectors: u32| {
        let mut config = persistent_config(csms, dir.path()).with_connectors(connectors);
        Protocol::V21.token().clone_into(&mut config.ws_subprotocol);
        config.protocol = Protocol::V21;
        Station2::spawn(config, Arc::new(SystemClock))
    };
    let (station, task) = spawn(&csms, 2);
    timeout(STEP, station.connect()).await.unwrap().unwrap();
    wait_booted(&station).await;
    enable_terminal(&csms, &[]).await;
    timeout(STEP, station.send(Command2::PlugIn { evse: 2 }))
        .await
        .unwrap()
        .unwrap();
    let answer = match timeout(
        STEP,
        station.send(Command2::PayByCard {
            evse: Some(2),
            psp_ref: Some("PSP-R".to_owned()),
            details: BTreeMap::new(),
            settlement: SettlementOutcome::Settled,
        }),
    )
    .await
    .unwrap()
    .unwrap()
    {
        Outcome2::Response { payload } => payload,
        other => panic!("pay_by_card answered {other:?}"),
    };
    let tx = answer["transaction_id"].clone();
    // Every event of the transaction is answered: nothing of it waits in the queue.
    wait_snapshot(&station, "the delivered card transaction", |s| {
        s.queued_events == 0
            && s.evse(2)
                .and_then(|e| e.transaction.as_ref())
                .is_some_and(|t| tx.as_str() == Some(t.transaction_id.as_str()))
    })
    .await;
    stop(&station, task).await;

    let mark = csms.mark();
    let (station, task) = spawn(&csms, 1);
    timeout(STEP, station.connect()).await.unwrap().unwrap();
    let ended = csms
        .wait_for_call_after(
            mark,
            "TransactionEvent",
            |p| p["eventType"] == "Ended" && p["transactionInfo"]["transactionId"] == tx,
            STEP,
        )
        .await
        .unwrap();
    assert_eq!(ended["transactionInfo"]["stoppedReason"], "PowerLoss");
    let settlement = csms
        .wait_for_call_after(mark, "NotifySettlement", |p| p["pspRef"] == "PSP-R", STEP)
        .await
        .unwrap();
    assert_eq!(settlement["transactionId"], tx, "{settlement}");
    assert_eq!(station.snapshot().evses.len(), 1);
    stop(&station, task).await;
    csms.shutdown().await;
}
