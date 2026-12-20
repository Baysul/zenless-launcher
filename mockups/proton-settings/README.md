**A · Single column.** All seven entries fit beside the splash art at 1280×720. Longer lists push the folder picker below the fold. In `src/ui.rs`, widen the existing column slightly, move the catalog and file controls above the list in `proton_builds()`, and let `tool_row()` swap its actions for progress or confirmation.

**B · Selected build inspector.** The right pane keeps the active build and compatibility folder visible while the list scrolls. It repeats the selected name and covers more artwork. In `src/ui.rs`, give the settings route a wider horizontal container and render the selected tool’s actions alongside the scrolling list.

**C · Grouped by management.** Separating custom builds from externally managed and unavailable tools explains which entries can be removed. The columns can become uneven. In `src/ui.rs`, group tools by usability first and origin second, then render two flex columns with shared rows.

**Recommendation — A.** It keeps selection, download progress and removal attached to the relevant builds while preserving the launcher’s composition. In all three snapshots DW-Proton’s Update button has already changed to progress. Only offer Update when the provider is known and a newer release exists. The compatibility path is illustrative.
