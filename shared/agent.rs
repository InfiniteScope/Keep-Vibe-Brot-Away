//! Shared endpoint contract and control-flow helpers for the desktop and native adapters.

// Apply a single conditional effect. Bindings stay local to the selected arm.
// Unlike return_if! this convention is for effects, not control flow.
#[macro_export]
macro_rules! when {
    (let $pat:pat = $expr:expr => $action:expr) => {
        if let $pat = $expr {
            $action;
        }
    };
    ($condition:expr => $action:expr) => {
        if $condition {
            $action;
        }
    };
}

// Guard clauses share the same early-return convention for commands, options and verdicts.
#[macro_export]
macro_rules! return_if {
    (let $pat:pat = $expr:expr, $value:expr $(,)?) => {
        if let $pat = $expr {return $value;}
    };
    ($condition:expr $(, $value:expr)? $(,)?) => {
        if $condition { return $($value)?; }
    };
}

macro_rules! wire {
    ($codec:path; $($record:item)+) => {
        $(#[derive(Default, $codec)] #[serde(rename_all = "camelCase")] $record)+
    };
}

wire! { serde::Deserialize;
    #[derive(Debug, Clone, serde::Serialize)] #[serde(default)]
    pub struct EndpointInfo { pub port: u16, pub hello_token: String, pub event_token: String }
}
