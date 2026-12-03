//! JSON Schemas for the whole protocol, for documentation, for clients in
//! other languages, and for the golden test that catches accidental wire
//! changes (`tests/golden/schema.json`).

use schemars::JsonSchema;
use serde_json::{Map, Value};

use crate::event::EventEnvelope;
use crate::message::{ClientMessage, ServerMessage};

fn schema_of<T: JsonSchema>() -> Value {
    schemars::schema_for!(T).to_value()
}

/// `{"protocol": 1, "client": {...}, "server": {...}, "event": {...}}`.
pub fn protocol_schema() -> Value {
    let mut m = Map::new();
    m.insert("protocol".into(), Value::from(crate::PROTOCOL_VERSION));
    m.insert("client".into(), schema_of::<ClientMessage>());
    m.insert("server".into(), schema_of::<ServerMessage>());
    m.insert("event".into(), schema_of::<EventEnvelope>());
    Value::Object(m)
}

/// The schema of one event line of `fast-ios events --json`.
pub fn event_line_schema() -> Value {
    schema_of::<EventEnvelope>()
}
