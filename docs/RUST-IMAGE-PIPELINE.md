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
