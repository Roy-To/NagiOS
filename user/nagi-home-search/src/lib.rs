#![feature(panic_update_hook, ptr_metadata)]

//! User-space contracts and deterministic host implementation for Home and
//! Search. The host preview uses explicit in-memory fixtures; target runtime
//! adapters are intentionally separate from this preview backend.

pub mod actions;
pub mod fixtures;
pub mod home;
pub mod home_screen;
#[cfg(all(target_os = "linux", feature = "linux-product-entry"))]
pub mod inherited;
pub mod localization;
#[cfg(all(unix, feature = "linux-product-entry"))]
pub mod product;
pub mod registry;
pub mod screen;
pub mod search;
pub mod surface;

pub use actions::{ActionAvailability, CapabilityContext, CapabilityId, TypedAction};
pub use home::{HomeApp, HomeController, HomeDataSource, HomeError, HomeSnapshot};
pub use home_screen::{HomeFrame, HomeKeyAction, HomePhase, HomeRow, HomeScreen};
pub use localization::{Locale, LocalizationCatalog};
pub use registry::{
    AppAvailability, AppDescriptor, AppListing, AppRegistry, CompositeAppRegistry, IconMetadata,
    PackageRegistryAdapter, RegistryError, RegistrySnapshot,
};
pub use screen::{
    CategoryTab, OpenRefusal, SearchFrame, SearchIssue, SearchKey, SearchKeyAction, SearchPhase,
    SearchRow, SearchScreen,
};
pub use search::{
    CancellationToken, MatchReason, ProviderDescriptor, ProviderError, ProviderId,
    ProviderSelection, SearchCandidate, SearchCategory, SearchContext, SearchCoordinator,
    SearchError, SearchIdentity, SearchProvider, SearchQuery, SearchRequestId, SearchResponse,
    SearchResult, SearchText,
};
