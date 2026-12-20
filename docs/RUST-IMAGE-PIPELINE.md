# Rust 图片加载管线（最小改动接入）

本次以完整 EhPanda Swift 源码为基础，**UI 布局、功能页面和其它业务逻辑保持不变**，
只替换阅读器图片加载的性能关键路径（网络下载、重试、过期地址刷新、校验与缓存）。

## 改动范围

| 文件 | 改动 |
|---|---|
| `rust/` | 新增 Rust workspace：`ehpanda-core`（API/解析）、`ehpanda-image`（下载/校验/缓存/预取）、`ehpanda-ffi`（C ABI） |
| `rust/include/EhPandaCore/ehpanda.h` + `module.modulemap` | Swift 可见的 C 接口与模块声明 |
| `Scripts/build-rust-core-ios.sh` | 为真机/模拟器构建 Rust 静态库并合成 `AppPackage/RustCore/EhPandaCore.xcframework` |
| `AppPackage/Package.swift` | 增加 `EhPandaCore` binary target；`ImageClient` 依赖并在链接阶段加入 Security/SystemConfiguration/CoreFoundation |
| `AppPackage/Sources/ImageClient/ImageClient.swift` | 实时 `URLSession.shared` 下载改走 `ehpanda_fetch_image`；测试注入的 stub `URLSession` 保留原路径 |
| `AppPackage/Sources/ReadingFeature/ReadingViewComponents.swift` / `ReadingView.swift` | 把页面的 `/s/` 地址传给 `ImageClient` 作为 Referer 与过期刷新入口（仅参数透传） |
| `.github/workflows/build-unsigned-ipa.yml` | 归档前安装 Rust iOS 目标并生成 XCFramework |

## Rust 管线解决的问题

- **图片地址过期（403/404/410）**：`ehpanda_fetch_image` 收到 `ImageHostExpired` 时，用 `/s/` 页面地址重新解析一次并重下；MPV 页面不误用普通图片页解析。
- **瞬时失败**：429 / 5xx / 超时按指数退避 + 上限重试（`ImageClientConfig::max_attempts=4`）。
- **请求头**：从 `HTTPCookieStorage.shared` 汇总 E-Hentai/ExHentai/论坛 Cookie 传入 Rust jar；统一 iOS User-Agent；以 `/s/` 页作 Referer。
- **流式下载与校验**：`bytes_stream` 按块写入 `.part`，保留头部/尾部探测；拒绝 HTML/错误页，校验魔数、尺寸、帧数、结束标记、Content-Length、SHA-256。
- **缓存**：`.part` → 不可变数据文件 → 原子元数据；读取校验哈希；限流/5xx 等失败不留半截文件。
- **并发控制**：全局/每主机信号量限制并发；Swift 原有 prefetch coordinator 与 DataCache 继续生效。
- **保持兼容**：Swift 侧的 placeholder 指纹（登录墙/限额图）、ImageIO 可解码性检查、DataCache 读写与所有 UI 状态不变。
- **测试路径不受影响**：`ImageClient` 的 stub `URLSession` 测试继续走原下载路径（`urlSession === URLSession.shared` 才用 Rust）。

## 验证

- 本机：`cargo check/clippy`（`rust/` workspace）通过；`ehpanda-ffi` 单测 4 个通过；`ehpanda-core`/`ehpanda-image` 测试保留在 `rust/tests/fixtures`。
- GitHub Actions：[run 50615795402](https://github.com/lunklumm/EhPanda-rust-image/actions/runs/50615795402)（success，Xcode 27.1 / iOS 27）
  - Rust XCFramework 构建成功
  - SwiftLint 通过
  - `xcodebuild archive`、未签名 IPA 打包、artifact 上传全部成功
  - Artifact：`EhPanda-unsigned-ipa`（id `17362198840`，23,263,108 字节 zip）
- 未完成/限制：本机 Windows 无 Xcode/真机，未做真机运行验证；IPA 未签名；MPV 过期地址由 Swift 原有逻辑处理（Rust 仅做重试与校验）。

## iPhone 反馈后的修复（第二次）

首版 IPA 在 iPhone 上出现“滑走再划回已加载的图片会重新加载、速度没有变化”，
复查后确认了两个实际问题，并做了针对性修复：

- **每次重新出现都会清空已加载状态并重新取图**：`ByteRoutedReaderImage.load()` 每次
  `.task(id:)` 重新执行时先执行 `loaded = nil`，即使 Swift `DataCache` 命中也要重新读盘、
  重新解码，大图会有明显占位/重载感。
  - 新增 `ReaderImageAssetMemoryCache`（`Mutex` 保护、`Sendable`），按稳定图片键保存
    `ImageAsset`（同时覆盖 keystamp 变化）；不设张数或固定内存上限，已加载页面在本次
    会话中持续保留，只在系统发出内存警告时整体清空。
  - `fetchReaderImageAsset` 先命中会话内存缓存，未命中时才走 DataCache/Rust；成功后在
    返回前缓存。静态图片额外执行 `UIImage.preparingForDisplay()`，在后台线程完成解码准备。
  - `ByteRoutedReaderImage` 初始化时若内存缓存已有该页则直接以已解码图片起步；
    `load()` 在清空状态前先查缓存，已看过的页面划回时不再出现加载占位。
- **预取占满 Rust 并发槽位，前台页排在其后**：Swift 预取此前对整窗 URL 同时发起任务，
  而 Rust FFI 全局并发默认 8，当前屏页面可能排在预取之后。
  - Swift 预取并发限制为 2（`ImageClient.maxConcurrentReaderPrefetch`）。
  - `ehpanda-ffi::image_config` 提高为全局 12、单主机 6，为前台/可见页保留余量。
- 回归测试：`ImageClientTests` 新增
  `readerImageAssetReusesDecodedCacheAcrossKeystampChange`——首次用 `keystamp=1` 的地址
  加载后，把 stub 网络改成 500 并用 `keystamp=2` 的同一页再次取图，断言仍成功且不再
  访问网络；另新增 `readerImageCacheRetainsPagesWithoutFixedLimit`，连续加载 45 页后
  断言第一页仍在内存缓存中。
- 验证运行：
  - iOS Simulator 测试：run `50624143313`（`Verify image cache`，Xcode 27 / iPhone Air
    模拟器，`ImageClientTests`）成功。
  - 新 IPA 构建：run `50621584747` 成功（artifact `EhPanda-unsigned-ipa`）。
- 仍待真机确认：首屏/首次加载耗时主要受网络与图片主机影响，本次修复保证“已加载页面
  回滚不再重下/重解码”并避免预取抢占前台；真实网络速度仍需在同一台 iPhone 上安装新
  IPA 后测量。

## 构建

在 `lunklumm/EhPanda-rust-image` 的 Actions 运行 `Build unsigned IPA`，或在本机 macOS：

```bash
bash Scripts/build-rust-core-ios.sh
xcodebuild archive \
  -project EhPanda.xcodeproj -scheme EhPanda \
  -destination 'generic/platform=iOS' \
  -archivePath "$RUNNER_TEMP/EhPanda.xcarchive" \
  -skipMacroValidation -skipPackagePluginValidation \
  CODE_SIGN_IDENTITY= CODE_SIGN_ENTITLEMENTS= CODE_SIGNING_ALLOWED=NO \
  CODE_SIGNING_REQUIRED=NO GCC_OPTIMIZATION_LEVEL=s SWIFT_OPTIMIZATION_LEVEL=-O
```
