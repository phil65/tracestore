//! A jq filter over the sessions of all agents.

use std::time::Duration;

use jaq_json::Val;
use serde::Serialize;
use serde_json::value::RawValue;

use super::list::Item;
use super::{AgentSession, Filter, Found, Picked, Stop, Stopped, StoreError, counted};
use crate::jq::{self, Jq, Limits};
use crate::{Session, Store};

/// How long a query can take if its filter doesn't say.
const TIMEOUT: Duration = Duration::from_mins(1);

/// What a jq filter gave for a session.
#[derive(Debug, Clone, Serialize)]
pub struct Outputs {
    pub session: AgentSession,
    pub values: Vec<Box<RawValue>>,
}

/// Run a jq filter on each session that `filter` lets through, the last active first.
///
/// The input is an [`AgentSession`] as JSON, with `messages`, `usage` and `skipped` of its
/// [`Session`]. Sessions without an output are left out. An error in one ends the outputs of that
/// one only, and is in [`Found::errors`].
///
/// `filter.limit` is how many sessions are looked at, `limits` how much can come out of them:
/// then [`Found::stopped`] is [`Stopped::Size`]. Without a `filter.timeout`, it is a minute. What
/// can't be stopped is a filter that needs all of the memory in few steps (`"x" * 1e12`).
#[must_use]
pub fn query(stores: &[Store], jq: &Jq, filter: &Filter, limits: &Limits) -> Found<Outputs> {
    let timeout = filter.timeout.unwrap_or(TIMEOUT);
    let stop = Stop::new(Some(timeout), filter.cancel.clone());
    let mut found = Found::default();
    let picked = Picked::new(stores, filter, &stop, &mut found);
    let work = |item: &Item| {
        let read = picked.read(&item.session)?;
        Ok(read.map(|(session, matches)| {
            let listed = counted(&item.session, &session, matches);
            let outcome = jq.run(|| input(&listed, session), &stop, limits);
            (listed, outcome)
        }))
    };
    let (mut outputs, mut bytes) = (0, 0);
    picked.each(&stop, &mut found, work, |(session, outcome), found| {
        let mut values = outcome.values;
        let fits = values.iter().take_while(|value| {
            outputs += 1;
            bytes += value.get().len();
            outputs <= limits.outputs && bytes <= limits.bytes
        });
        let fits = fits.count();
        let too_much = fits < values.len();
        values.truncate(fits);
        if let Some(message) = outcome.error.filter(|_| !too_much) {
            found.errors.push(StoreError {
                agent: session.agent,
                place: session.id.clone(),
                message,
            });
        }
        if !values.is_empty() {
            found.results.push(Outputs { session, values });
        }
        too_much.then_some(Stopped::Size).or(outcome.stopped)
    });
    found
}

/// The session as jq gets it. Each message goes as soon as it is converted.
fn input(listed: &AgentSession, session: Session) -> Result<Val, serde_json::Error> {
    let messages = session.messages.into_iter();
    let messages: Val = messages
        .map(|message| jq::value(&message))
        .collect::<Result<_, _>>()?;
    let mut input = jq::value(listed)?;
    if let Val::Obj(fields) = &mut input {
        let fields = std::rc::Rc::make_mut(fields);
        fields.insert(jq::name("usage"), jq::value(&session.usage)?);
        fields.insert(jq::name("skipped"), jq::value(&session.skipped)?);
        fields.insert(jq::name("messages"), messages);
    }
    Ok(input)
}
