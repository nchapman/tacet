use std::collections::VecDeque;
use std::sync::{Arc, Mutex};

use axum::body::Body;
use futures_util::{StreamExt, stream};
use serde::Serialize;

// Match radio_relay's four listener permits. A downstream body can outlive
// its upstream permit (e.g. the last buffered chunk hasn't been read yet).
const MAX_ACTIVE: usize = 4;

#[derive(Debug, PartialEq, Eq, Serialize, Clone)]
#[serde(rename_all = "camelCase")]
pub(super) struct OpenedFacts {
    pub delivery: &'static str,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub codec: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub profile: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub bitrate_kbps: Option<u32>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub bitrate_source: Option<&'static str>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub sample_rate: Option<u32>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub channels: Option<u32>,
}

#[derive(Clone, Copy, PartialEq, Eq)]
pub(super) struct Trace([u8; 16]);

impl Trace {
    pub(super) fn parse(raw: &str) -> Option<Self> {
        if raw.len() != 36
            || !raw.bytes().enumerate().all(|(i, b)| match i {
                8 | 13 | 18 | 23 => b == b'-',
                _ => b.is_ascii_hexdigit(),
            })
        {
            return None;
        }
        let mut bytes = [0; 16];
        hex::decode_to_slice(raw.replace('-', ""), &mut bytes).ok()?;
        Some(Self(bytes))
    }
}

#[derive(Default)]
pub(super) struct OpenStreams(Mutex<VecDeque<(Trace, Arc<OpenedFacts>)>>);

impl OpenStreams {
    pub(super) fn facts(&self, trace: Trace) -> Option<OpenedFacts> {
        self.0
            .lock()
            .unwrap()
            .iter()
            .find(|(key, _)| *key == trace)
            .map(|(_, facts)| (**facts).clone())
    }

    pub(super) fn register(self: &Arc<Self>, trace: Trace, facts: OpenedFacts, body: Body) -> Body {
        let facts = Arc::new(facts);
        {
            let mut entries = self.0.lock().unwrap();
            entries.retain(|(key, _)| *key != trace);
            if entries.len() == MAX_ACTIVE {
                entries.pop_front();
            }
            entries.push_back((trace, Arc::clone(&facts)));
        }
        let guard = Registration {
            streams: Arc::clone(self),
            facts,
        };
        Body::from_stream(stream::try_unfold(
            (guard, body.into_data_stream()),
            |(guard, mut stream)| async move {
                Ok::<_, axum::Error>(
                    stream
                        .next()
                        .await
                        .transpose()?
                        .map(|chunk| (chunk, (guard, stream))),
                )
            },
        ))
    }
}

struct Registration {
    streams: Arc<OpenStreams>,
    facts: Arc<OpenedFacts>,
}

impl Drop for Registration {
    fn drop(&mut self) {
        // Compare this open, not its reusable queue trace.
        self.streams
            .0
            .lock()
            .unwrap()
            .retain(|(_, facts)| !Arc::ptr_eq(facts, &self.facts));
    }
}
