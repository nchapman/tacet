pub mod autoscan;
pub mod migrations;
pub mod probe;
pub mod scanner;
pub mod store;
pub mod types;

pub use autoscan::{AutoScanConfig, AutoScanner};
pub use probe::{AudioProps, probe_audio};
pub use scanner::Catalog;
pub use store::{
    AlbumEnrichmentUpdate, DeviceSettings, EnrichmentStats, EntityTag, ListeningStats, PlayContext,
    PlayEventRecord, PlayHistoryEntry, PlayOutcome, PlaylistDetail, PlaylistItem, PlaylistSummary,
    PlaylistTrackInput, RecQobuzMapEntry, RecentCooldowns, RecentPlayRecency, SyncedRemotePlaylist,
    SyncedRemotePlaylistItem, TopArtistEntry, TrackEnrichmentPatch, TrackFeedback,
    validate_playlist_description, validate_playlist_name,
};
pub use types::*;

#[cfg(test)]
mod tests;
