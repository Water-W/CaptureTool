# CaptureTool architecture

## Windows capture in Stage 1

The platform crate calls Per-Monitor DPI Awareness V2 before desktop geometry is read. Monitor IDs use the GDI display device name so the CLI can match monitor enumeration, DXGI outputs, and DisplayConfig source paths. Window hit testing can use DWM extended frame bounds in Z-order.

D3D11 devices are created on every DXGI adapter with an active output. Each output has a Desktop Duplication session and reuses its staging texture across frames of the same size and format. The backend requests scRGB FP16 and BGRA8 with `DuplicateOutput1`, with `DuplicateOutput` as the compatibility path. A frame lease releases DXGI ownership even if readback fails. No-change frames reuse the last CPU snapshot, and an access loss recreates the duplication session once. GDI `BitBlt` with `CAPTUREBLT` covers outputs where duplication is unavailable.

Stage 1 copies the GPU surface to a staging texture and packs the mapped rows into owned CPU memory. Portrait monitors are rotated during packing. Each monitor has its own acquisition timestamp and per-monitor captures run sequentially. Recreate the capturer after display topology changes to update its monitor inventory and adapter mapping.

## GPU-resident overlay in Stage 2

Capture each output before showing its overlay. Hold the duplication frame while copying it into an application-owned GPU texture on the same adapter. Sample that texture in the `wgpu` overlay via a supported native interop path, then draw selection dimming and handles in a separate pass. Here, zero-copy means avoiding the CPU round trip along the preview path. DDA frame lifetime and API ownership still require a GPU copy unless the backend can safely share the original image.

Match the capture and render adapters where sharing requires it. On multi-GPU systems, bind each preview to its capture adapter or use an explicit compatible cross-adapter transfer. Use staging readback for export and when native interop is unavailable. After selection, copy or read back the selected region and send packed rows to the CPU encoder.

## 1:1 HiDPI geometry

Use physical virtual-desktop coordinates throughout capture and hit testing, including negative monitor origins. Convert logical pointer coordinates to physical pixels once at the window-system boundary, using the scale for that output. Keep each overlay surface sized to its monitor in physical pixels. Subtract the monitor origin for image-local crops, use half-open rectangles, and sample texel centers at 1:1 scale.

## HDR and ICC

Each monitor carries its ICM profile bytes and the DisplayConfig SDR white level when available. FP16 captures retain linear scRGB values where 1.0 represents 80 nits. The SDR exporter normalizes exposure to the monitor's SDR white and applies a peak-based Reinhard shoulder near diffuse white, followed by the sRGB transfer function. SDR values below the knee retain their original linear values. Desktop BGRA8 and FP16 conversions emit opaque alpha.

The SDR BGRA8 path carries the monitor profile through crop and export when available. The Windows FP16 path keeps the monitor profile on the monitor record because tone-mapped pixels use sRGB primaries and transfer. PNG embeds an applicable ICC profile as iCCP or emits sRGB metadata for unprofiled sRGB images. The PNG compression itself is lossless for the exported SDR pixels. DIBV5 uses bottom-up BGRA with channel masks and embeds the profile when present. General ICC transforms and HDR-native file export are future work.

## Platform roadmap

- **Windows** adds tray and global shortcut entry points, per-monitor overlays, adapter-aware GPU interop, and display-change handling.
- **macOS** uses ScreenCaptureKit, IOSurface/Metal interop, Retina backing geometry, ColorSync profiles, and the native pasteboard.
- **Android** uses MediaProjection with the system consent flow and native frame buffers. The existing Rust crop and PNG functions become the basis of the Android NDK and UniFFI integration.
