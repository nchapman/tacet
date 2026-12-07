pub mod didl;
pub mod discovery;
pub mod gena;
pub(crate) mod http;
pub mod monitor;
pub mod renderer;
pub(crate) mod xml;

pub use didl::{
    DLNA_FEATURES_SEEKABLE, DLNA_FEATURES_STREAMING, DLNA_FEATURES_TRANSCODED,
    DLNA_FEATURES_TRANSCODED_SEEKABLE, MediaItem, build_didl, escape_xml, escape_xml_attr,
    escape_xml_text, format_upnp_duration, negotiate_mime, parse_upnp_duration,
};
pub use discovery::{
    connect_by_url, discover, is_allowed_renderer_ip, local_ip_for_host, probe_location,
    validate_renderer_url,
};
pub use gena::{
    DeviceEvent, GenaClient, SERVICE_AV_TRANSPORT, SERVICE_RENDERING_CONTROL, parse_gena_timeout,
    parse_notify_body,
};
pub use monitor::{Monitor, MonitorCallbacks, MonitorConfig};
pub use renderer::{
    Controller, QueueController, Renderer, RendererInfo, Result, SongcastController,
    TransportStatus, TransportTrackMeta, URN_AV_TRANSPORT_1, URN_CONNECTION_MANAGER_1,
    URN_LINKPLAY_PLAYQUEUE_1, URN_RENDERING_CONTROL_1, UpnpError, extract_xml_text,
    new_soap_http_client, parse_didl_track_meta,
};

#[cfg(test)]
mod tests;
