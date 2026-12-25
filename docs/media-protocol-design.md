# 媒体协议设计方案（danmo-agent model-client）

> 归属：danmo-agent 通用媒体客户端。danmo-work 当前没有视频/媒体功能，P3 对接已撤销；本文留在本仓库作为当时的设计记录。
>
> 状态：草案 v2 · 2026-12-20
> 参考：`danmo-film/core/adapter/gen` + `core/port`（仅借鉴通用媒体核心，**不移植影片生产业务层**）
> 定位：**通用视频/图像/音频客户端封装**。不做高层业务抽象（无多镜头编译/对白/ShotGroup/group_manifest）。
> 范围：本轮只做 danmo-agent（model-client / model-types）；danmo-work 能力目录与路由随后；不做 UI。

## 1. 背景与问题

当前 `model-client/src/media.rs` 硬编码厂商原生协议：

- `match provider_id` 硬编码臂（含 `alibaba-token-plan-cn` 等目录别名）——词汇耦合。
- 模型名前缀硬分支（qwen-image/wan2.x/z-image → multimodal vs text2image；视频仅 wan3.0，其余硬报错）。
- `VideoRequest` 语义不全：`reference_image_urls.first()` 被当首帧（**参考图 ≠ 首帧**）；无尾帧/参考音频。
- minimax 视频端点 `/v2/video_generation` 对原生 H3（`/hailuo/v2/video_generation`）不正确（中继才成立）。
- 无能力校验、无统一契约、新模型必须改代码。

## 2. 设计原则

**通用媒体客户端**：封装"语义请求 → 厂商线协议 → 异步任务/轮询/结果"，不含任何影片生产业务概念。

与 chat 架构同构的事实/行为分层：

| 层 | 性质 | 归属 | 增长驱动 |
|---|---|---|---|
| 能力目录 capability | **事实**·config 数据 | danmo-work | 新模型加数据行，免代码 |
| 媒体协议 protocol | **行为**·厂商线协议编码 | danmo-agent model-client | 真实新协议才加代码 |
| 语义请求 request | 中立契约 | model-types | 稳定 |

信条：**能力是 config 拥有的事实，绝不从模型名猜测**；fail-loud，无兜底。

术语：媒体单位叫**协议（protocol）**（整套线协议，无共享父协议，故不叫方言）。

**协议 id = `{vendor}_{wire}`，不含模型名**：`minimax_hailuo_video` / `alibaba_video_synthesis` / `alibaba_image`。**一个 wire = 一个协议注册**；wan3.0 与 happywan 共用 `alibaba_video_synthesis`（线协议相同），模型 id（wan3.0-video / happywan / MiniMax-H3）是 `VideoRequest.model` **请求数据**，不是协议。client 构造绑定线协议（B1），不按模型名查注册表。能力限制差异（参考数/时长/prompt 长度）是 config 事实，非协议行为。

**协议形态 B1**：一个 MediaClient 绑定一个选中的协议（同 chat `LlmClient` 绑定一个 `ResolvedModel`）。协议是客户端构造参数；调用方只传语义请求，**不传 body 拼装函数**。

## 3. 目标架构

```
用户 UI 选协议/profile
        │
danmo-work：能力目录(config) + 路由 + fail-loud 校验
        │  选中 protocol_id，注入能力事实
        ▼
model-types：中立语义请求 VideoRequest/ImageRequest/AudioRequest + MediaCapability
        ▼
model-client：MediaClient(绑定协议) + MediaProtocol trait + 命名注册表
        │  minimax_hailuo_video / alibaba_video_synthesis / alibaba_video_synthesis …
        ▼
厂商线协议（端点 + body + 异步头 + 轮询 + 响应解析）
```

### 3.1 model-types（中立契约，显式通用字段）

```rust
pub enum MediaKind { Image, Video, Speech }

pub struct VideoRequest {
    pub prompt: String,
    pub first_frame_image: Option<String>,    // 首帧
    pub last_frame_image: Option<String>,     // 尾帧
    pub reference_image_urls: Vec<String>,    // 参考图（多张）
    pub reference_video_url: Option<String>,  // 参考视频
    pub reference_audio_url: Option<String>,  // 参考音频
    pub duration_sec: Option<f64>,
    pub resolution: Option<String>,           // 480P/720P/1080P
    pub aspect_ratio: Option<String>,         // 16:9 / 9:16 / 1:1
    pub fps: Option<f64>,
    pub generate_audio: bool,
    pub negative_prompt: String,
}

pub struct ImageRequest {
    pub prompt: String,
    pub mode: ImageMode,                      // T2i | I2i
    pub reference_image_urls: Vec<String>,
    pub size: Option<String>,
    pub negative_prompt: String,
}

pub struct AudioRequest {
    pub text: String,
    pub voice: String,
    pub format: Option<String>,
    pub speed: Option<f64>,
    pub emotion: Option<String>,
}

/// 每模型验证过的通用能力事实（config 数据，非名字猜测）。
pub struct MediaCapability {
    pub model_id: String,
    pub kind: MediaKind,
    pub first_frame: bool, pub last_frame: bool,
    pub reference_image: bool, pub reference_video: bool, pub reference_audio: bool,
    pub native_audio: bool,
    pub max_duration_sec: Option<f64>,
    pub max_reference_images: Option<usize>,
    pub supported_resolutions: Vec<String>,
    pub resolution_presets: Vec<ResolutionPreset>,  // tier → landscape/portrait
    pub fps: Vec<f64>,
}

pub struct MediaTask { pub id: String, pub status: String, pub kind: MediaKind,
                       pub result_url: Option<String>, pub raw: Value }
```

首/尾帧/参考视频是**独立显式字段**（通用视频生成概念），不用角色标签抽象。

### 3.2 model-client（协议行为，B1）

```rust
/// 一个命名协议 = 一套厂商线协议编码。body 拼装是协议内部职责。
pub trait MediaProtocol: Send + Sync {
    fn id(&self) -> &str;                       // "minimax_hailuo_video"
    fn kind(&self) -> MediaKind;
    fn create_video(&self, req: &VideoRequest) -> Result<MediaHttpRequest, MediaError>;
    fn create_image(&self, req: &ImageRequest) -> Result<MediaHttpRequest, MediaError>;
    fn create_audio(&self, req: &AudioRequest) -> Result<MediaHttpRequest, MediaError>;
    fn poll(&self, task_id: &str) -> MediaHttpRequest;
    fn parse_task(&self, body: &Value) -> Result<MediaTask, MediaError>;
    fn async_polling(&self) -> bool;
}

/// 协议→传输的内部结构，调用方不可见。
pub struct MediaHttpRequest { pub method: Method, pub path: String, pub body: Value, pub headers: HeaderMap }

pub struct MediaRegistry { protocols: HashMap<String, Arc<dyn MediaProtocol>> }

pub struct MediaEndpoint {
    pub protocol_id: String,        // 用户选的协议
    pub base_url: String,
    pub api_key: String,
    pub workspace_id: Option<String>,  // happywan 专属域名
    pub region: Option<String>,
}

pub struct MediaClient { endpoint: MediaEndpoint, protocol: Arc<dyn MediaProtocol>, http: reqwest::Client }

impl MediaClient {
    pub fn builder(endpoint: MediaEndpoint, registry: &MediaRegistry) -> MediaClientBuilder;
    // 调用方只传语义请求；协议内部拼 body
    pub async fn create_video(&self, req: VideoRequest) -> Result<MediaTask, MediaError>;
    pub async fn create_image(&self, req: ImageRequest) -> Result<MediaTask, MediaError>;
    pub async fn create_audio(&self, req: AudioRequest) -> Result<MediaTask, MediaError>;
    pub async fn get_task(&self, task_id: &str) -> Result<MediaTask, MediaError>;
    pub fn iter_task_sse(&self, task_id: &str) -> impl Stream<Item = MediaEvent>;
}
```

调用形态：

```rust
let client = MediaClient::builder(endpoint /* protocol_id="minimax_hailuo_video" */, &registry).build()?;
let task = client.create_video(VideoRequest { prompt, first_frame_image, .. }).await?;
```

- 端点原生 vs 中继：协议按 base_url 或 endpoint 显式 flavor 处理（minimax 原生 `/hailuo/v2` vs 中继 `/v2`）。
- 能力校验：work 路由层 fail-loud（注入 MediaCapability）；client 做基本必填校验。

### 3.3 danmo-work（能力数据 + 路由，随后）

- 能力目录 config（每模型一行 MediaCapability 事实）。
- 路由：profile/model → 选协议 + 校验能力 + 构造 MediaClient。
- 新模型加数据行；新协议加 danmo-agent 代码。

## 4. 协议清单（最近优先）

| 协议 id | 媒体 | 端点/要点 | 优先级 |
|---|---|---|---|
| `minimax_hailuo_video` | video | 原生 `/hailuo/v2/video_generation`，中继 `/v2`；首尾帧/多参考/参考音视频 | P0 |
| `alibaba_video_synthesis` | video | `video-synthesis` + `X-DashScope-Async`；wan3.0-video/prime | P0 |
| `alibaba_video_synthesis` | video | 专属域名 `{WorkspaceId}.{region}.maas.aliyuncs.com` | P0 |
| `alibaba_image` | image | multimodal-generation（参考图）vs text2image（t2i） | P1 |
| `minimax_image` / `minimax_speech` | image/audio | `/v1/image_generation` / `/v1/t2a_v2` | P1 |
| `volcengine_image` / `volcengine_speech` | image/audio | `/api/v3/images/generations`；语音需 voice | P1 |
| `openai_image` / `openai_speech` | image/audio | `/images/generations` / `/audio/speech` | P2 |
| `danmo_make_*` | all | 内部 `/api/{images,videos,audios}/generations` | P2 |

## 5. 迁移计划

- **P0 骨架**：model-types 通用请求 + MediaCapability；model-client MediaProtocol trait + MediaRegistry + MediaClient(B1)；wiremock 基建。
- **P1 最近协议**：minimax_hailuo_video（修端点 bug）、alibaba_video_synthesis、alibaba_video_synthesis（专属域名）。每协议请求体测试。
- **P2 其余协议**：qwen_image、minimax/volcengine/openai image+speech、danmo-make。拆旧 match 臂。
- **P3 work 对接**：能力目录 config + 路由 + fail-loud 校验。
- 保持 feature 门控（image/video/speech）。

## 6. 验证

- 每协议 wiremock **请求体级**测试（端点/body 字段/异步头/轮询）。
- 能力校验测试（首尾帧/参考支持、duration ≤ max、resolution 合法）。
- 门禁：fmt / clippy -D warnings / test --all-features / doc / example。

## 7. 明确不做（业务抽象边界）

danmo-film 的影片生产层**不移植**：GenerationSemantic 生产意图枚举（omni_multishot/reference_group/audio_driven）、ShotSpec 多镜头编译、OmniDialogue 对白锁定、group_manifest、entity/look/location/motion/voice/style 生产角色、ShotGroup/previz。这些是 danmo-film 业务，留在 danmo-film。model-client 只做通用媒体生成封装。

## 8. 待决问题

1. **happywan WorkspaceId/region**：放 MediaEndpoint 配置（已预留字段）——确认。
2. **原生 vs 中继端点**：按 base_url 自动判断，还是 endpoint 显式 `flavor: native|relay`？
3. **能力初始数据**：复用 danmo-film `video_model_params` 的通用字段（剥离生产字段）？
4. **音频**本轮一并做，还是先视频+图像？

## 10. 实施状态（2026-12-20）

**已完成 P0+P1+P2（danmo-agent）**：
- model-types：VideoRequest 补首/尾帧/参考音视频/aspect/fps/generate_audio；SpeechRequest 补 speed/emotion；新增 MediaCapability + ResolutionPreset + validate_capability（fail-loud）。
- model-client media.rs 重写为协议抽象：MediaProtocol trait + MediaRegistry + MediaClient(B1) + MediaEndpoint{protocol_id,base_url,api_key,flavor} + MediaHttpRequest(内部) + 通用传输。
- 13 个命名协议：minimax_hailuo_video / alibaba_video_synthesis / alibaba_video_synthesis / alibaba_image / minimax_image / minimax_speech / volcengine_image / volcengine_video / volcengine_speech / openai_image / openai_speech / alibaba_speech / danmo_make。builtin_registry() 预装。
- 修 minimax H3 端点：flavor Native→/hailuo/v2/video_generation，Relay→/v2/video_generation。
- qwen_image 按 mode/参考图选 multimodal vs text2i，**不再名字前缀猜测**。
- 11 个 media 请求体级测试 + 能力校验 + 注册表测试。门禁：agent workspace 27 套件、work server 178/178、clippy/fmt/doc 绿。

**待办**：
- ~~P3 danmo-work 对接~~ **撤销**：danmo-work 当前无视频/媒体功能，媒体客户端是 danmo-agent 独立通用库；待有真实消费方（work 将来做媒体功能或其他 Rust 调用方）再接，不做无目标的集成。
- happywan **已按官方 Model Studio API 参考核实实现**（2026-12-08 版）：`input.media` 类型列表（first_frame/last_frame/reference_image/reference_video/reference_audio）+ parameters.ratio（非 aspect_ratio）+ 整数 duration + audio + X-DashScope-Async + workspace 域名 base_url。有请求体级测试。
- SSE 进度流（iter_task_sse）尚未实现，当前仅轮询 get_task。
- stage_input（本地文件上传/base64）尚未实现；当前调用方负责把资产解析成 URL/base64。
- 能力初始数据复用 danmo-film video_model_params 通用字段（仅有消费方时）。
- wan3.0-video **已核实并修正**：官方确认与 happywan 同一 video-synthesis 线协议（input.media 类型列表，无 img_url）。两者合并为共享协议 AlibabaVideoSynthesis{id}，按 alibaba_video_synthesis / alibaba_video_synthesis 两个名字注册；差异仅在能力限制（参考图 wan3≤10/happywan≤50、参考视频 ≤5/≤10、时长 ≤30s/≤45s、prompt ≤20000/≤25000，wan3 多 file/link 类型）——属 config 能力事实，非协议行为。
