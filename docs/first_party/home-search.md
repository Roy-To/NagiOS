# Home + Search Workstream

This note records the Home (`M-APP-04`) and Search (`M-APP-07`) implementation
in `user/nagi-home-search`. The implementation is isolated from M17 and the
other first-party app worktrees.

## Boundaries

- `HomeController` projects `WorkspaceId` and `ObjectId` references from the
  shared `nagi-model`; `HomeDataSource` is the integration boundary for a Nagi
  Workspace service. The preview source is explicitly in-memory fixture data.
  When that source fails, `HomeSnapshot` still lists the apps and sets
  `workspace_unavailable`, so that a host can tell an unread workspace from
  having none. The Home app list surface does not show it yet. A snapshot fails
  only when no apps can be listed.
- `AppRegistry` is data-driven. `PackageRegistryAdapter` reads installed
  manifests from the existing M16 `PackageService`; installed packages remain
  unlaunchable until a user-space app launcher exists. `CompositeAppRegistry`
  merges registry sources and rejects duplicate app IDs. `AppRegistry::list`
  gives every app or an error. `AppRegistry::available` gives the apps of the
  sources that could be read and marks the listing `incomplete` when one could
  not; it fails only on a duplicate app ID or without any readable source. Home
  and `AppSearchProvider` use it, set `HomeSnapshot::apps_incomplete` and report
  `ProviderIssueKind::Partial`, and so never pass a part off as the whole.
- `SharedPackageRegistry` gives the same view of a `PackageService` that others
  install into, and reads it for every request. `AppSearchProvider` searches an
  `AppRegistry` by the names in both languages and by description, except for the
  description that all packages share. With the two together, Home and Search
  show an installed or removed app the next time they ask.
- `SearchProvider` isolates apps, files, notes, activity, actions, and
  workspaces. `SearchCoordinator` applies provider selection, cancellation,
  deadlines, permission filters, deterministic ranking, identity deduplication,
  and result limits. File, note, activity, action, and workspace preview
  providers use fixtures and do not read host or guest user data.
- Search results keep presentation fields separate from typed app, object,
  workspace, and action identities. Opening a preview displays the typed
  target; it does not dispatch an OS action.
- The preview language selector changes only the preview locale. English
  (`en-US`) and Japanese (`ja-JP`) strings come from one catalog; missing
  Japanese entries fall back to English.

## Host preview

Run from the repository root:

```sh
cargo run --manifest-path user/nagi-home-search/Cargo.toml --bin home-search-preview
```

The server binds to `127.0.0.1:4173`. It embeds its HTML, CSS, and JavaScript,
uses a restrictive same-origin content policy, and serves only fixture-backed
Home and Search API responses. The preview includes first-party app statuses,
workspace references, files, notes, activity, actions, and workspaces. It
supports English/Japanese, keyboard search, result categories, cancellation,
and typed action inspection.

## Search surface

`screen.rs` owns the Search state and maps key presses to it: typing, Backspace,
Delete, Up/Down, Enter and Escape. Left/Right, Home and End move the caret in
the text, which typing changes there; moving it keeps the results and the
selected row. When the results have more than one category, Tab
moves the focus to a strip that counts them, and Left/Right, Home and End choose
one. A primary click on a visible tab also chooses and focuses it. Clicking the
search field places the caret in the visible text and keeps the current filter.
The status
then names the category. The host tells the screen the size it draws at
with `set_surface`; without room for the strip, no key, hint or accessibility
node refers to it. The choice filters the received results only: it
does not ask a provider for more, and a coordinator's result limit applies
before it. `surface.rs` draws that state with the shared colors
and the shared app font at any surface size. Both run without a window, an
input device or a provider. A host maps physical keys to `SearchKey`, runs the
search a key press asks for, presents the image, and dispatches the typed action
with its own permission checks. It must not pass Enter while the image reports
that the selected row, or any letter of its title, is not on it. While no row is
selected the rule does not apply: Enter then opens nothing, and only searches
again.

When a provider timed out, failed or could read only a part, the status calls
the answer incomplete, also where the problem itself has no room, and Enter
searches again while no row is selected. A missing permission does neither, as
another search would not change it.

## Home app list surface

`home_screen.rs` owns the Home app list and maps key presses to it: Up/Down,
Home and End select, Enter starts the selected app, Tab opens Search, Escape
closes. Tab works in every state, as Search does not need the app list, and
returns the typed `OpenSearch` action, which the host checks and dispatches; the
state of Home is kept for the way back. It lists what the registry returned. An
app that the registry or the permissions do not allow to start stays in the list
with the reason, and Enter then shows that reason instead of returning an
action. After a failed load no earlier app stays, and Enter asks for a new
snapshot; the selected app is selected again if the next list has it. When some
apps could not be read, the status says so after the count, and Enter asks for a
new snapshot while no row is selected. `surface.rs` draws it with the rows of
the Search surface. While apps are listed the same rule applies: a host must not
pass Enter while the image reports that the selected row is not on it. After a
failed load, or while apps are missing and no row is selected, the rule does not
apply: the host passes Enter, which asks for the list again and starts nothing.
App descriptions are written for the browser preview and are not drawn. The
shared font has no U+30CA yet, so the Japanese name of Terminal shows one box.

## Product session

`product.rs` (Unix, feature `linux-product-entry`) runs both screens on the
Desktop surface contract. It maps the keys of the US layout, puts typed text
that already waits into one picture, and draws before any other key acts. Enter
does nothing while the selected row is not on the picture. Search covers the app
list only and takes up to 256 bytes of text. The session starts nothing: it ends
with the typed action the user chose, and its caller decides what to do.

`nagi-home-product` is the executable. It takes `--locale en-US` or `ja-JP` and
the surface on descriptor 3. PID 1 may also give it the version 1 Home owner
channel on descriptor 4. Home then reads the apps the owner permits and sends
the one chosen by the user back to the owner before exiting. An unavailable
owner listing is shown as a failed load, separately from a successful empty
list. A refused open keeps Home visible and selects that app with a localized
message; an accepted open exits cleanly so PID 1 can start the app after Home
is gone. A successful owner listing lets Home search the shown apps and send
the selected one back; an unavailable listing grants no search permission, and
PID 1 still decides whether to open the app. Home never treats those entries as
its own authority. Settings and Calendar use the Home catalog's localized
names in both languages, whatever display names their owner sends.

PID 1 does not supply descriptor 4 yet. Without it the executable uses
`NoAppList`, claims no permission and says that the app list could not be
loaded. It never shows fixture apps. No package or image contains it.

## Verification and remaining runtime integration

The focused Rust test suite covers the app registry and M16 package adapter,
workspace permission filtering, typed actions, localization, empty and
zero-result queries, exact/prefix/substring ranking, Unicode and Japanese,
multiple providers, provider failures/timeouts, explicit cancellation, stale
request suppression, capability filtering, duplicate identities, deterministic
ties, provider selection, and a 25,000-candidate result-limit fixture.

Nagi-target integration has not been run. The current runtime does not expose a
general Home Workspace data service, app process launcher, Search provider
services, or shared action dispatcher. Connect those services through the
interfaces above when they are available. This does not block the host core or
preview; fixture-backed results are never presented as Nagi production data.
