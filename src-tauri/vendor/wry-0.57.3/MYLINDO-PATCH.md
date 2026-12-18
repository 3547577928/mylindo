# Mylindo patch

This is Wry 0.57.3 with one local change in
`src/wkwebview/navigation.rs`: navigation actions whose `targetFrame` is
explicitly not the main frame are allowed without invoking the application's
navigation callback.

Mylindo uses that callback to route top-level supported-site navigations
between windows. Without this patch, an iframe can unexpectedly switch the
application's foreground site. Download handling and main-frame routing are
unchanged.

Remove this vendored patch when Wry exposes equivalent main-frame filtering or
includes this behavior upstream.

`build.rs` also declares the existing `macos_12_unavailable` cfg to
`check-cfg`; this only silences a path-dependency lint and changes no behavior.
