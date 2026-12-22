mod connect_local;
mod connect_plain;
mod connect_ws;
mod connect_ws_browser;
mod options;
mod proof;

pub use options::{
    ConnectKeyLocalOptions, ConnectKeyOptions, ConnectKeyPlainOptions, ConnectLocalOptions,
    ConnectPlainOptions, ConnectWsBrowserOptions, ReconnectLocalOptions, ReconnectOptions,
    ReconnectPlainOptions,
};

pub(crate) use connect_local::connect_local;
pub(crate) use connect_plain::connect_plain;
pub(crate) use connect_ws::connect_ws;
pub(crate) use connect_ws_browser::connect_ws_browser;
pub(crate) use proof::{
    connect_key, connect_key_local, connect_key_plain, connect_key_ws, reconnect, reconnect_local,
    reconnect_plain, reconnect_ws,
};
