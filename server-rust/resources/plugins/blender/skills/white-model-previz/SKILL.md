---
name: white-model-previz
source: builtin
description: >-
  Turn any storyboard into a verified Blender white-model / blockout previz video:
  spatial layout, coarse blocking, props ownership, camera moves, timing, and cut
  points. Accepts loose input (free text, CSV, Markdown tables, partial JSON) and
  fills required fields with recorded assumptions. Use for 白模预演、白模视频、
  blockout animatic、镜头调度与运镜预演、per-shot export.
license: MIT
compatibility: Requires the blender skill (MCP bridge or headless CLI), python3, ffmpeg, ffprobe
metadata:
  author: danmo
  version: "1.0.0"
  category: creative
---

# 白模预演视频制作

把分镜编译成可校验的 Blender blockout：**空间结构、人物大调度、道具归属、机位、
运镜、时长和剪辑点**。默认不做五官、表情、口型、手指细节、毛发、布料、材质质感或
正式表演。

本技能只负责“分镜 → 白模”的领域规则。Blender 的安装、连接、bpy 写法、渲染命令
以 `blender` 技能为准；产物之后交给谁、被哪个生成模型消费，不在本技能范围内。

## 适用边界

做：场景体块、人物粗模、站位/朝向/视线、大动作、道具大运动、机位与剪辑、冷光/
剪影、逐镜 MP4 和总片。

不做：按参考图还原本尊、精细动作、口型、正式配音、真实材质、付费视频生成；
除非用户另行明确要求。

适用对象不限于某类项目：短剧、动画、广告、游戏过场、讲解视频、分镜脚本草稿都
可以。不预设存在某个制作系统，也不写死任何平台的字段。

参考图未提供时，明确写“使用替身，未验证外形”，不能声称已按图塑形。白模只引导
motion / blocking / pacing；人物外观、服装、道具设定由正式实体资料决定。

## 必备资料

1. `references/reference-boundaries.md`：细节删减判据，以及 motion / camera /
   performance / structure / appearance 的参考语义边界。
2. `references/storyboard-contract.md`：权威 JSON 合约、必填字段、硬校验与 `inferred`。
3. `references/input-coercion.md`：不规范输入如何转合约、字段推导规则、`--strict`。
4. `references/deliverables.md`：交付物清单与验收口径。

## 脚本路径

下文用 `$PREVIZ` 指代本技能的校验脚本。先按宿主 home 解析一次：

```bash
PREVIZ="${WORK_HOME:-$HOME/.danmo-work}/plugins/blender/skills/white-model-previz/scripts/previz.py"
test -f "$PREVIZ" || echo "previz.py not found; read_skill path is the source of truth"
```

## 工作流

### 1. 保护现有工程

- 续作时先保存并备份 `.blend`，列出已有相机、markers、角色、道具和帧范围。
- 不删除或覆盖用户文件；历史总片保留，新交付使用明确的新文件名。
- 代码仓库有改动时，新增 previz 文件，不回退或格式化无关代码。

### 2. 先归一化输入，再碰 Blender

输入可能是一段自由文本、一张分镜表、半结构化 JSON，或已经是合约。先统一成合约：

```bash
python3 "$PREVIZ" ingest storyboard.raw.md -o build/storyboard.json
```

`ingest` 会输出：

- `build/storyboard.json`：补齐后的权威合约；
- 每个镜头的 `inferred` 字段与依据；
- 顶层 `assumptions[]`；
- 同目录的 `ingest_review.md`：按镜列出“原文 → 补全值 → 依据”。

**必须把 assumptions 读回给用户再开始建模。** 不要静默接受推导结果。

已有合约时直接进入下一步。

以有序 `shots[]` 为唯一时间线来源。显示编号（如 `3A`）只是标签，**不能用来排序**。

使用脚本生成权威帧表：

```bash
python3 "$PREVIZ" normalize build/storyboard.json -o build/previz_manifest.json
```

必须先拆出所有剪辑点：正反打、插入、反应镜头都是独立 editorial shot。不要把多
切点的 19 秒视频当成一个 group 的 guide clip。

### 3. 用“基线场景 + 每镜完整补丁”，禁止状态漂移

每镜都从同一场景基线加该镜补丁求值，补丁完整覆盖：

- 角色位置、旋转、缩放、四肢大姿态、视线；
- 道具位置与持物归属；
- 相机、目标点、焦距、景深；
- 逐对象/集合可见性；
- 灯光能量、曝光、世界环境；
- marker、frame_start/end、输出路径。

不得依赖上一镜残留的 `hide_render`、曝光、灯光能量或角色姿态。修改镜头顺序时，
从权威帧表重编译，不手工搬一批 keyframes。

对象命名与父子关系、相机指向、显隐补丁的写法见 `blender/references/control.md`；
本技能不重复。

### 4. 建模只做粗结构

- 使用稳定对象名与集合：`PV_ENV_*`、`PV_PROP_*`、`PV_<Character>_*`、
  `Cam_<ShotID>`、`Target_<ShotID>`。
- 角色根节点和道具挂点使用 **scale=(1,1,1) 的 Empty**；尺寸写入 mesh data，不把
  非单位缩放的 mesh 当道具父节点。
- 每个角色有统一标准身高；不能在不同镜头靠临时缩放补救比例。
- 每镜生成对象索引，包含角色根节点、关节、道具挂点、相机、目标和关键陈设。

### 5. 先做几何校验，再看渲染图

在必拍节拍帧（开始、动作点、结束、切点前后）检查：

- `world_to_camera_view`：应入画主体的头/手/关键道具在画幅内，不能被前景无意遮住；
- 头/肩高度和人物比例一致；脚底接触地面；
- 手到目标的距离不超过臂长；指尖不穿屏幕/桌面；
- 画面左右、朝向、深度、持物手与分镜一致；
- 相邻镜头无未声明的越轴，离场者不会无入场说明地回来。

投影说主体出画时，不能因“截图看起来还行”而通过。

### 6. 大动作与运镜

- 表演只用少量关键姿态：站立/坐下、抬臂、指向、收手、转身、下蹲、走出；走动
  末端回到可读姿态。
- 不在白模阶段做完整步态、手指、唇形和微表情。
- 相机推/摇/移与手持噪声分层：先在每个噪声帧求值主动画，再加小扰动，不能用末帧
  值覆盖前面的运镜关键帧。
- 手持默认幅度很小；推镜、摇镜、跟拍的动机帧要与台词/动作点对应。

### 7. 预览与验收

动画渲染前至少输出：开始帧、动作帧、结束帧；有切镜时额外输出切点前后帧。检查：

- 构图和主体大小；
- 道具是否真实可见、是否因父级缩放而缩小；
- 遮挡、穿模、越轴、出画与入画；
- 光线是否把白模吹白，剪影是否仍有轮廓；
- 没有为满足一个镜头而破坏另一镜。

### 8. 渲染与导出必须可恢复

- 先保存 `.blend`，按镜独立渲染，长片分段，不把一次 GUI 长渲染当唯一交付手段。
- 推荐 PNG 序列后编码；直接 MP4 时也必须分段并用 ffprobe 验证。
- 输出先写临时文件，校验通过后原子改名。`moov atom not found`、进程消失、帧数
  不符都视为失败。
- 每镜校验帧数、fps、宽高、时长；误差不得悄悄超过 1 帧。
- 用权威 manifest 切分、校验并重建总片：

```bash
python3 "$PREVIZ" split build/previz_manifest.json master.mp4 -o exports
python3 "$PREVIZ" verify build/previz_manifest.json exports --master exports/master.mp4
```

Blender 侧的具体渲染开关与 headless 命令见 `blender/references/render.md`。

### 9. 交付

每镜交付：MP4、开始/动作/结束预览、对象索引、镜头元数据。整段交付：总片、联系表、
归一化 manifest、`.blend`。完整清单见 `references/deliverables.md`。

修订时只重渲受影响镜头，再由 manifest 重建总片。不要以 `3shots.mp4`、`4shots.mp4`
这种累计文件名作为最终资产标识。

## 硬规则

1. 分镜顺序、帧区间、marker、相机、曝光、可见性必须来自同一份 manifest。
2. 父子挂点不得继承非单位缩放。
3. 必须验证画面投影与可达性，不靠反复盲调机位。
4. 每镜可独立重渲，导出必须 ffprobe 验证。
5. 多切点视频不得当作单个不可拆单元。
6. 不暗改故事事实、台词、人物外观或实体设定。
7. 不静默降级；不支持的参考视频能力要 fail loud。
8. 任何推导字段都要出现在 `inferred` / `assumptions[]` 里，并告知用户。
