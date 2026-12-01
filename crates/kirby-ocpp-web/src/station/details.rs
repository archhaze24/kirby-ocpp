//! The station-level state of an OCPP 2.x station under its EVSE cards: network profiles,
//! certificates, DER controls, event streams, payments and battery swap. Only the parts the
//! station reports show, and the whole section is absent while none does.

use leptos::prelude::*;

use super::features::{
    BatterySwap, Certificate, DerAlarm, DerControl, Features, Network, Payments, Stream,
    certificate_kind, der_state, der_window, slots, stream_cadence, stream_state, stream_target,
    swap_phase,
};
use super::model::Overview;
use crate::ui::{CopyButton, Time, count_noun};
use crate::util::clean;

#[component]
pub fn StationDetails(overview: Memo<Overview>) -> impl IntoView {
    let features = Memo::new(move |_| overview.with(|o| o.features.clone()));
    // Each part renders again only when its own data changes.
    let network = Memo::new(move |_| features.with(|f| f.network.clone()));
    let security = Memo::new(move |_| {
        features.with(|f| {
            f.has_security().then(|| {
                (
                    f.certificates.clone(),
                    f.certificate_requests,
                    f.security_events,
                )
            })
        })
    });
    let der = Memo::new(move |_| {
        features.with(|f| {
            f.has_der()
                .then(|| (f.der_alarm.clone(), f.der_controls.clone()))
        })
    });
    let streams = Memo::new(move |_| features.with(|f| f.streams.clone()));
    let payments = Memo::new(move |_| features.with(|f| f.payments.clone()));
    let swap = Memo::new(move |_| features.with(|f| f.battery_swap.clone()));
    view! {
        <Show when=move || !features.with(Features::is_empty)>
            <section class="section station-details" aria-label="Station details">
                <header class="section-head">
                    <h3>"Station details"</h3>
                </header>
                <div class="detail-grid">
                    {move || network.get().map(|network| view! { <NetworkPart network=network/> })}
                    {move || security.get().map(|(certificates, requests, events)| view! {
                        <SecurityPart certificates=certificates requests=requests events=events/>
                    })}
                    {move || der.get().map(|(alarm, controls)| view! { <DerPart alarm=alarm controls=controls/> })}
                    {move || {
                        let streams = streams.get();
                        (!streams.is_empty()).then(|| view! { <StreamsPart streams=streams/> })
                    }}
                    {move || {
                        let payments = payments.get();
                        (!payments.is_empty()).then(|| view! { <PaymentsPart payments=payments/> })
                    }}
                    {move || swap.get().map(|swap| view! { <SwapPart swap=swap/> })}
                </div>
            </section>
        </Show>
    }
}

/// A status word in a chip.
#[component]
fn Chip(text: &'static str, tone: &'static str) -> impl IntoView {
    view! { <span class=format!("chip chip-{tone}")>{text}</span> }
}

#[component]
fn NetworkPart(network: Network) -> impl IntoView {
    let priority: Vec<String> = network.priority.iter().map(u64::to_string).collect();
    let active = network.active_slot;
    view! {
        <div class="detail-part">
            <h4 class="part-title">
                "Network profiles"
                <span class="part-aside">{format!("Priority {}", priority.join(", "))}</span>
            </h4>
            <ul class="part-rows">
                {network.profiles.into_iter().map(|p| {
                    let mut facts = vec![format!("Security profile {}", p.security)];
                    if let Some(identity) = &p.identity {
                        facts.push(format!("identity {}", clean(identity)));
                    }
                    if p.has_password {
                        facts.push("own password".to_owned());
                    }
                    if p.command_line {
                        facts.push("command line".to_owned());
                    }
                    view! {
                        <li class="part-row">
                            <div class="row-head">
                                <span class="row-name">{format!("Slot {}", p.slot)}</span>
                                {(p.slot == active).then(|| view! { <Chip text="In use" tone="ok"/> })}
                            </div>
                            <div class="row-text mono">{clean(&p.url)}</div>
                            <div class="row-meta">{facts.join(" · ")}</div>
                        </li>
                    }
                }).collect_view()}
            </ul>
        </div>
    }
}

#[component]
fn SecurityPart(certificates: Vec<Certificate>, requests: u64, events: u64) -> impl IntoView {
    let count = |n: u64| usize::try_from(n).unwrap_or(usize::MAX);
    view! {
        <div class="detail-part">
            <h4 class="part-title">"Certificates"</h4>
            {certificates.is_empty().then(|| view! { <p class="row-meta">"None installed."</p> })}
            <ul class="part-rows">
                {certificates.into_iter().map(|c| view! {
                    <li class="part-row">
                        <div class="row-head">
                            <span class="row-name" title=clean(&c.kind)>{certificate_kind(&clean(&c.kind))}</span>
                        </div>
                        <div class="row-text">{clean(&c.subject)}</div>
                        {c.not_after.map(|ts| view! { <div class="row-meta">"Valid until " <Time ts=ts/></div> })}
                    </li>
                }).collect_view()}
            </ul>
            {(requests > 0).then(|| view! {
                <p class="part-note tone-busy">{format!("{} pending (SignCertificate)", count_noun(count(requests), "certificate request", "certificate requests"))}</p>
            })}
            {(events > 0).then(|| view! {
                <p class="part-note tone-busy">{format!("{} for the CSMS to answer", count_noun(count(events), "security event waits", "security events wait"))}</p>
            })}
        </div>
    }
}

#[component]
fn DerPart(alarm: Option<DerAlarm>, controls: Vec<DerControl>) -> impl IntoView {
    view! {
        <div class="detail-part">
            <h4 class="part-title">"DER controls"</h4>
            {alarm.map(|alarm| view! {
                <div class="part-alarm" role="status">
                    <div class="row-head">
                        <Chip text="Alarm" tone="bad"/>
                        <span class="row-name">{clean(&alarm.control_type)}</span>
                    </div>
                    <div class="row-text">{clean(&alarm.fault)}</div>
                    {alarm.since.map(|ts| view! { <div class="row-meta">"Since " <Time ts=ts/></div> })}
                </div>
            })}
            {controls.is_empty().then(|| view! { <p class="row-meta">"No control stored."</p> })}
            <ul class="part-rows">
                {controls.into_iter().map(|c| {
                    let (state, tone) = der_state(&c);
                    let window = der_window(&c);
                    view! {
                        <li class="part-row" class:part-row-off=c.superseded>
                            <div class="row-head">
                                <span class="row-name">{clean(&c.control_type)}</span>
                                <Chip text=state tone=tone/>
                            </div>
                            <div class="row-meta">
                                <span class="mono">{clean(&c.id)}</span>
                                " · "
                                {c.start_time.clone().filter(|_| !c.is_default).map(|ts| view! { "from " <Time ts=ts/> " " })}
                                {window}
                                {format!(" · priority {}", c.priority)}
                            </div>
                        </li>
                    }
                }).collect_view()}
            </ul>
        </div>
    }
}

#[component]
fn StreamsPart(streams: Vec<Stream>) -> impl IntoView {
    view! {
        <div class="detail-part">
            <h4 class="part-title">"Event streams"</h4>
            <ul class="part-rows">
                {streams.into_iter().map(|s| {
                    let (state, tone) = stream_state(&s.state);
                    let cadence = stream_cadence(&s);
                    let meta = if s.buffered > 0 {
                        let buffered = count_noun(usize::try_from(s.buffered).unwrap_or(usize::MAX), "value", "values");
                        format!("{cadence} · {buffered} buffered")
                    } else {
                        cadence
                    };
                    view! {
                        <li class="part-row">
                            <div class="row-head">
                                <span class="row-name">{format!("Stream {}", s.id)}</span>
                                <Chip text=state tone=tone/>
                            </div>
                            <div class="row-text">{clean(&stream_target(&s))}</div>
                            <div class="row-meta">{meta}</div>
                        </li>
                    }
                }).collect_view()}
            </ul>
        </div>
    }
}

#[component]
fn PaymentsPart(payments: Payments) -> impl IntoView {
    let Payments {
        open_cards,
        web,
        pending_settlements,
        receipt_url,
    } = payments;
    view! {
        <div class="detail-part">
            <h4 class="part-title">"Payments"</h4>
            <dl class="part-facts">
                {(open_cards > 0).then(|| view! {
                    <dt>"Card payments"</dt>
                    <dd>{format!("{open_cards} open, on the EVSE cards")}</dd>
                })}
                {(web > 0).then(|| view! {
                    <dt>"Web payments"</dt>
                    <dd>{count_noun(web, "EVSE", "EVSEs")}</dd>
                })}
                {(pending_settlements > 0).then(|| view! {
                    <dt>"Settlements"</dt>
                    <dd class="tone-busy">{format!("{pending_settlements} waiting to be sent")}</dd>
                })}
                {receipt_url.map(|url| {
                    let url = clean(&url);
                    let copy = url.clone();
                    view! {
                        <dt>"Last receipt"</dt>
                        <dd class="url-value">
                            <span class="mono">{url}</span>
                            <CopyButton text=Signal::derive(move || copy.clone()) title="Copy the receipt URL"/>
                        </dd>
                    }
                })}
            </dl>
        </div>
    }
}

#[component]
fn SwapPart(swap: BatterySwap) -> impl IntoView {
    let BatterySwap {
        batteries,
        ready,
        swap,
        pending_messages,
    } = swap;
    view! {
        <div class="detail-part">
            <h4 class="part-title">"Battery swap"</h4>
            <dl class="part-facts">
                <dt>"Batteries"</dt>
                <dd>{if batteries == 0 {
                    "No battery in the slots".to_owned()
                } else {
                    format!("{batteries} in the slots, {ready} ready")
                }}</dd>
                {match swap {
                    Some(swap) => view! {
                        <dt>"Swap"</dt>
                        <dd>
                            <span class="tone-active">{swap_phase(&swap.phase)}</span>
                            <span class="row-meta">{format!(
                                " · request {} {}",
                                swap.request_id,
                                if swap.remote { "from the CSMS" } else { "at the station" }
                            )}</span>
                        </dd>
                        {(!swap.inserted.is_empty()).then(|| view! {
                            <dt>"Returned"</dt>
                            <dd>{slots(&swap.inserted)}</dd>
                        })}
                        {(!swap.offered.is_empty()).then(|| view! {
                            <dt>"Offered"</dt>
                            <dd>{slots(&swap.offered)}</dd>
                        })}
                        {swap.until.map(|ts| view! {
                            <dt>"Times out"</dt>
                            <dd><Time ts=ts/></dd>
                        })}
                    }
                    .into_any(),
                    None => view! {
                        <dt>"Swap"</dt>
                        <dd class="muted">"None in progress"</dd>
                    }
                    .into_any(),
                }}
                {(pending_messages > 0).then(|| view! {
                    <dt>"Waiting"</dt>
                    <dd class="tone-busy">{count_noun(usize::try_from(pending_messages).unwrap_or(usize::MAX), "message", "messages")}</dd>
                })}
            </dl>
        </div>
    }
}
