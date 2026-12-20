# Fixtures — Record 阶段保存

这些 HTML 文件逐字节拷贝自本地 Swift 仓库：

```text
E:\DS工作区\ehpanda-src\AppPackage\Sources\TestingSupport\Resources\Parser\
```

| 文件 | 来源 | 用途 |
|---|---|---|
| `GalleryDetail.html` | `Gallery/GalleryDetail.html` | 详情解析等价（标题、评分、标签、预览、评论） |
| `GalleryMPVKeys.html` | `Gallery/GalleryMPVKeys.html` | MPV keys / imagelist 解析 |
| `GalleryNormalImageURL.html` | `Gallery/GalleryNormalImageURL.html` | `/s/` 页图片地址、原图地址、skip-server id |
| `FrontPageMinimalList.html` / `MinimalPlusList.html` / `CompactList.html` / `ExtendedList.html` / `ThumbnailList.html` | `List/` | 5 种列表显示模式解析 |
| `PopularCompactList.html` | `List/PopularCompactList.html` | 热门列表 |
| `ToplistsCompactList.html` | `List/ToplistsCompactList.html` | 排行榜（50 条） |
| `IPBanned.html` | `Other/IPBanned.html` | IP 封禁错误分类 |
| `BandwidthExceeded.html` | `Other/BandwidthExceeded.html` | 响应错误分类 |
| `GalleryDetailWithGreeting.html` | `Other/GalleryDetailWithGreeting.html` | 普通页面不误判为错误 |

期望值抄自 Swift 测试：

- `ParserFeatureTests/Gallery/GalleryDetailParserTests.swift`
- `ParserFeatureTests/Gallery/GalleryMPVKeysParserTests.swift`
- `ParserFeatureTests/Gallery/GalleryImageURLParserTests.swift`
- `ParserFeatureTests/List/ListParserTests.swift` 与 `ListParserTestType.swift`
- `ParserFeatureTests/Other/DownloadPageErrorParserTests.swift`
- `ParserFeatureTests/Other/BanIntervalParserTests.swift`
- `NetworkingFeatureTests/GalleryRequestBaselineTests.swift`（列表 URL 与查询顺序）

图片 fixture 不在此目录：测试用 `image` 编码器现场生成确定性的 PNG/JPEG/GIF/WebP 头，
另有手工构造的 APNG/GIF/WebP 头用于动画元数据断言；48 页基准由 `ehpanda-bench`
的本地合成服务器提供（每张 480×720 噪声 PNG，字节数在报告中列出）。
