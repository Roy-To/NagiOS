//! Nagi Files domain and host-preview implementation.
//!
//! The host provider is deliberately sandboxed and is not the Nagi target
//! filesystem adapter. Target integration must implement [`FilesystemProvider`]
//! using the public Nagi storage and capability services.

mod action_api;
mod actions;
mod backend;
mod canvas;
mod capability;
mod component;
#[doc(hidden)]
pub mod key_input;
pub mod localization;
mod memory;
mod model;
#[cfg(unix)]
pub mod owner_channel;
#[doc(hidden)]
pub mod preview_cli;
mod sandbox;
mod search;
mod service;
#[cfg(unix)]
mod surface_adapter;
#[cfg(unix)]
mod surface_canvas;
#[cfg(unix)]
mod surface_session;
mod ui;

pub use action_api::{FilesActionApi, FilesActionCall, FilesActionResponse};
pub use actions::{find_action, ActionDescriptor, ActionRisk, FILES_ACTIONS};
pub use backend::{
    FilesOperationScopeToken, FilesystemProvider, ListingCursor, ListingDirection, ListingPage,
    ProviderAvailability, DIRECTORY_PAGE_SIZE,
};
pub use canvas::{draw_three_pane, FilesCanvas, FilesCanvasRect};
pub use capability::{CapabilityAuthorizer, CapabilityGrant, CapabilitySet};
pub use component::FilesComponent;
pub use memory::InMemoryProvider;
pub use model::*;
pub use sandbox::SandboxProvider;
#[cfg(target_os = "linux")]
pub use sandbox::{
    BorrowedFilesRootScope, C1SessionBoundFilesRootScope, OwnerScopedSandboxProvider,
};
pub use search::{DurableSearchRecord, FilesSearchProvider, SearchRecord};
pub use service::{
    ActivityEvent, ActivityOutcome, ActivitySink, CheckpointHook, CheckpointSnapshot, FilesService,
    HookStatus, NoopActivitySink, NoopCheckpointHook, OperationOutcome, OperationResult,
    WaybackCheckpointRequest, WorkspaceReferenceResult, WorkspaceReferenceSink,
};
#[cfg(unix)]
pub use surface_adapter::{
    FilesRgba8Canvas, FilesSurfaceAdapter, FilesSurfaceFramePresenter, FilesSurfaceInputReader,
};
#[cfg(unix)]
pub use surface_session::{
    run_brokered_files_surface_session, run_files_surface_session,
    run_home_selected_files_surface_session,
};
pub use ui::{
    render_three_pane, ContextPublisher, FilesApp, FilesLayout, FilesViewState, InspectorTab,
    LocationItem, SidebarItem, ViewLoadState,
};

#[cfg(test)]
mod tests;
