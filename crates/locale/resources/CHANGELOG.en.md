# Release notes

### 1.1.4.0-rc3

- RitsukageCapture is a Rust rewrite of RitsukageGif. Settings are stored separately. On first launch, you can import settings from the original app.
- Start a capture or recording and open editors and settings from the dashboard. Recent files show dimensions, size and time. Right-click to edit, copy or reveal a file.
- Selection handles low-contrast edges, nested controls and monitor boundaries more accurately and highlights the edge it snaps to.
- Open images in separate windows with dedicated tools, an object list and a properties panel.
- The animation editor groups tools by task and supports frame navigation and batch editing. Looping playback no longer makes the timeline jump back and forth. Image and animation imports run in the background with progress and cancellation.
- The script editor brings together file navigation, tabs, breakpoints and diagnostics. Files load and syntax checks run in the background.
- Video recording, review and local imports use native media components where available. Standard MP4 recording does not require a separate FFmpeg installation.
