# CaptureTool

**CaptureTool** 鏄竴娆句娇鐢?Rust 缂栧啓鐨勮法骞冲彴锛圵indows / macOS / Android锛夊睆骞曟埅鍥惧伐鍏凤紝鏍稿績杩芥眰 **鍘熺敓鐢昏川**锛堢墿鐞嗗儚绱?1:1銆丠DR/骞胯壊鍩熻壊褰╀繚鐪熴€佹棤鎹熷鍑猴級涓?**鍙嶅簲杩呴€?*锛堝父椹绘瀬杞汇€佺儹閿寮€銆丟PU 闆舵嫹璐濋瑙堬級銆?
CaptureTool is a cross-platform (Windows / macOS / Android) Rust screen capture utility engineered for **native pixel-exact image quality** (HiDPI 1:1, HDR/ICC color fidelity, lossless PNG/clipboard) and **instant responsiveness** (lightweight resident tray, zero-copy GPU overlay).

## Workspace Architecture / 宸ヤ綔鍖虹粨鏋?
- `crates/capture-core`: 绾?Rust 璺ㄥ钩鍙版牳蹇冿紙鐗╃悊鍍忕礌鍑犱綍銆佽鍓€丠DR scRGB FP16 鈫?SDR Filmic Tone Mapping銆侀珮閫熸棤鎹?PNG + `iCCP`/`sRGB` 缂栫爜銆乣CF_DIBV5` 缂栫爜锛夈€?- `crates/capture-platform`: 骞冲彴鍘熺敓閲囬泦涓庣郴缁熻兘鍔涙娊璞°€俉indows 绔敮鎸?PerMonitorV2 DPI銆佸 GPU DXGI Desktop Duplication锛圚DR FP16 & SDR锛夈€佹樉绀哄櫒 ICC 涓?SDR 鐧界偣璇诲彇銆丏WM 鐪熷疄绐楀彛杈圭晫鏋氫妇銆佸弻鏍煎紡锛坄PNG` + `CF_DIBV5`锛夋棤鎹熷壀璐存澘銆俶acOS / 鍏朵粬骞冲彴宸查鐣欑紪璇戞帴鍙ｃ€?- `crates/capture-overlay`: 澶氬睆 HiDPI 鍘熺敓 GPU 閫夊尯閬僵銆佺獥鍙ｈ竟鐣岃嚜鍔ㄥ惛闄勩€佹斁澶ч暅鍙栬壊涓庡疄鏃跺昂瀵?HUD銆?- `crates/capture-ffi`: 闈㈠悜 Android锛圞otlin + UniFFI锛夌殑 FFI 瀵煎嚭杈圭晫銆?- `apps/desktop`: 妗岄潰绔富绋嬪簭锛堝父椹荤郴缁熸墭鐩樸€佸叏灞€鐑敭銆佷互鍙?`--info` / `--dump` / `--copy` / `--capture-now` CLI 妯″紡锛夈€?
## Build & Run / 鏋勫缓涓庤繍琛?
闇€瑕佸畨瑁呯ǔ瀹氱増 Rust锛圵indows 闇€ MSVC 宸ュ叿閾句笌 Windows SDK锛夛細

```sh
cargo build --release --workspace
cargo test --workspace

# 鍚姩甯搁┗鎵樼洏涓庡叏灞€鐑敭锛堥粯璁?Ctrl+Shift+A 瑙﹀彂鎴浘锛?cargo run --release -p capturetool

# 绔嬪嵆鍛煎嚭浜や簰寮忔埅鍥鹃伄缃?cargo run --release -p capturetool -- --capture-now

# CLI 鎺㈤拡涓庢棤鎹熸姄灞忔祴璇?cargo run --release -p capturetool -- --info
cargo run --release -p capturetool -- --dump screenshot.png
cargo run --release -p capturetool -- --all screenshots
cargo run --release -p capturetool -- --copy
```

璇︾粏鏋舵瀯涓庤法骞冲彴婕旇繘璺嚎瑙?[docs/architecture.md](docs/architecture.md)銆?
