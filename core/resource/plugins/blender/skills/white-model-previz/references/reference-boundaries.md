# 白模参考与最终生成边界（调研结论）

调研日期：2026-12-07。

## 结论

白模不是“低画质最终片”，也不是通用控制视频。它是 **spatial / motion scaffold**：用最少几何表达空间、构图、调度、粗运动、镜头和节奏。外观与细表演必须由其他输入负责。

最实用的删减判据：

> 删除某项内容后，如果“谁在哪里、占多大、何时怎么动、镜头怎么拍、在哪里切、与谁/什么连续”都不变，这项内容就是本阶段不必要的细节。

但不同供应商对 `reference video` 的解释不同。不能把“运动参考”当成统一协议，也不能承诺模型一定只提取运动。

## 行业流程对应

1. **Editorial animatic**：镜头顺序、时长、台词/临时声、节奏；可以是静帧。
2. **3D Layout / Blocking / Previz**：空间比例、机位/镜头、站位、朝向、关键姿态、道具大运动、视线、遮挡、出入画、粗相机路径。
3. **Performance / Animation**：细手势、表情、口型、身体力学、接触与重量感；白模粗模不负责。
4. **Lookdev / Lighting / Final**：身份、服装、材质、场景美术、最终灯光色彩、物理特效与完成画面。

Blender Studio 的 editorial 流程会让 rough animatic 中的段落逐步被 layout shots、animated playblasts、final renders 替换；其 Layout/Previs 说明也把它定位为 storyboard animatic 与完整动画之间的中间步骤。Autodesk 将 previs 用于演员调度、相机与灯光等前期决策。

CHI 2026 的 PrevizWhiz 进一步把控制分为三级：3D blocking 的粗运动、结合风格帧的风格化运动、用外部 2D 视频补充细手势/表情的 control-video motion。其用户研究显示：早期走位和相机摇移用粗轨迹通常已足够；细手势、视线和表情只在特定叙事时刻需要，并应使用更细参考。

## 白模必须保留

### 空间与构图

- 场景单位、主要体块、门/桌/屏幕/道路等叙事锚点；
- 相机位置、高度、焦距/视角、机位侧、景深关系；
- 人物比例（只到影响视线、可达性、遮挡和占画比例的程度）；
- 画面左右、前中后景、轴线、遮挡关系。

### 粗运动与接触

- 角色重心/根节点路径、身体与头部大朝向；
- 站/坐/蹲、抬臂、指向、收手、转身、出入画；
- 道具归属、持物手、大位移、状态变化；
- 防止明显穿墙、穿屏、漂浮、脚底离地所需的粗碰撞和接触；
- 到达目标点的时间与镜头内相对节奏。

### 镜头与剪辑

- 镜头起止、推拉摇移跟的大路径；
- 切点、插入、反应镜头、出画/入画；
- 每镜时长与总片节奏。

### 可读性用光

- 只保留能读清体块、遮挡和剪影的粗光；
- 大屏冷光、门口逆光等可作为空间动机，但不是最终灯光设计；
- 叙事必需的红点/符号可保留，标注为 graphic marker，不是美术材质。

## 默认删除

- 五官、相似度、表情、口型、眼球微运动；
- 手指关节、精细抓握、复杂手部力学；
- 肌肉/皮肤变形、完整步态、重量感与惯性的精调；
- 毛发、布料、缝线、服装细节；
- 纹理、磨损、贴纸文字、logo、材质粗糙度、反射；
- 最终灯光比、色板、调色、光斑、镜头炫光、胶片颗粒；
- 最终景深、运动模糊、暗角等镜头美学（预览可读性需要时除外）；
- 与构图/调度无关的陈设、背景人群细节；
- 精确物理模拟、粒子、烟雾、碎裂和最终 VFX；
- 正式配音、口型同步、终混声音。

这些内容如果确属叙事关键，就升级到相应参考层，而不是偷偷塞进白模。

## 条件保留

| 内容 | 何时保留 |
|---|---|
| 角色比例 | 影响占画、遮挡、视线、可达性时；只保留粗比例 |
| 手部 | 指向/持物影响叙事时保留手掌体和方向，不做指节 |
| 接触/碰撞 | 会穿屏、穿桌、漂浮或改变路径时做粗约束 |
| 景深 | 仅为验证前后景可读性；不作为最终风格参考 |
| 运动模糊 | 默认关闭，避免污染结构参考 |
| 色彩 | 只为区分叙事标记；不让灰模色彩成为最终美术依据 |
| 灯光 | 仅为读形、剪影和光线动机；最终灯光另行设定 |
| 相机手持 | 只表达手持感与运动趋势，不要求逐帧复制噪声 |

## 参考图 / 参考视频语义边界

| 输入类型 | 主要控制 | 不应期待它控制 | 白模适用性 |
|---|---|---|---|
| 角色/场景/道具参考图 | 身份、外观、服装、材质、美术 | 路径、节奏、切点 | 白模不适合做外观参考 |
| 首帧/尾帧 keyframe | 边界帧的像素、构图、外观 | 中间路径和完整时长 | 默认不要把灰模当最终首帧 |
| 相机运动参考 | 相机 pan/tilt/zoom/path | 人物细表演、最终外观 | 适合；最好另给相机路径/相机专用参考 |
| 人物 motion reference | 身体、手势，部分模型还含表情 | 多镜头剪辑、任意复杂运镜 | 仅适合粗身体运动，且受模型限制 |
| performance capture | 真人表情、手势、身体表演 | 场景美术与镜头剪辑 | 白模不能替代真人表演视频 |
| structure / video-to-video | Pose、场景结构、布局，常可叠加外观改造 | 严格逐帧与跨镜一致性 | 适合粗 Layout，但需防灰模/光线泄漏 |
| source video / extend | 像素或视频连续、延展源片 | 仅提供抽象调度 | 白模通常不适用 |
| 文本提示 | 叙事、外观、动作意图和补充说明 | 稳定空间与精确时序 | 与白模互补，不替代白模 |

### 官方差异实例

- **Adobe Firefly** 的 Camera Motion reference 明确提取 pans、zooms、tilts、motion path；这里“运动参考”主要指相机。
- **Kling 3.0 Motion Control** 输入是外观参考图 + 人物 motion video；官方建议单人、连续单镜头、人物始终在画面内，避免 cuts 和 camera movement，并建议真人动作。它还可能只提取有效动作时长而缩短输出。这不是通用运镜/多角色 Layout 接口。
- **Runway Act-Two** 是 performance capture：表演视频可控制表情，character image 输入时 gesture 开关还控制姿势、手势和身体运动。细表演应使用真人表演参考，而不是无脸白模。
- **Runway Gen-4 References** 用图像保持人物/场景在不同光线、地点和处理下的一致性，属于外观/身份参考层。
- **Luma Modify / Ray3** 使用 pose、facial expression、scene structure 等信号；新版本将 Motion、Structure、Characters 作为可独立调节的控制。白模可管布局和运动强度，但源片外观与表演也可能被保留。
- **PrevizWhiz（CHI 2026）** 明确把粗 3D 轨迹用于 pacing/composition，把细手势/表情交给外部 2D reference；同时提醒生成结果仍存在连续性、可控性和跨镜漂移。

## 与最终生成的权限划分

### 白模为权威

- 空间尺寸与相对位置；
- 构图、机位侧、镜头大运动；
- 人物粗调度、朝向、出入画；
- 道具归属与大运动；
- 粗节奏、切点。

### 正式实体/美术参考为权威

- 人物身份、脸、体型美术、服装；
- 道具设计、材质、文字标识；
- 场景美术、色彩、最终灯光；
- 最终表演、口型、细手势、物理与 VFX。

### 剪辑/EDL 为权威

- 最终镜头顺序和交付时长；
- 生成 take 的实际长度；
- 音视频同步与最终合成。

视频模型可能缩短有效动作、漂移外观或不按帧执行切点，因此最终时序必须以实测 take duration 进入 EDL，不能以白模帧数替代成片测量。

## 推荐交付，而不是“一条万能白模 MP4”

1. `layout.mp4`：中性灰模、无最终 DOF/调色/运动模糊，供空间与结构参考。
2. `camera_path.json` / 相机专用参考：只描述机位和运镜。
3. `performance_reference.mp4`：只有需要细表演时提供真人或详细动画参考。
4. `character/location/prop reference images`：正式外观与身份。
5. `style_frame.png`：经确认的最终视觉方向，与白模分文件。
6. `previz_manifest.json`：镜头、帧区间、参考角色、group 映射与导出校验。

## 调研来源

- Blender Studio, Editorial: https://studio.blender.org/tools/artist-guide/pre-production/editorial/
- Blender Studio, Wing It! Layout and Previs: https://studio.blender.org/blog/wing-it-a-lesson-in-the-mixture-of-layout-and-previs
- Autodesk, What Is Previs: https://www.autodesk.com/solutions/previsualization-software
- Hu et al., PrevizWhiz, CHI 2026, DOI 10.1145/3772318.3790534: https://arxiv.org/html/2602.03838v1
- Kling 3.0 Motion Control: https://kling.ai/document-api/api/video/3-0-omni/motion-control
- Runway Act-Two: https://help.runwayml.com/hc/en-us/articles/42311337895827-Performance-Capture-with-Act-Two
- Runway Gen-4 References: https://help.runwayml.com/hc/en-us/articles/40042718905875-Creating-with-Gen-4-Image-References
- Adobe Firefly Camera Motion Reference: https://helpx.adobe.com/firefly/web/work-with-audio-and-video/work-with-video/match-camera-motion-to-reference-video.html
- Luma Modify Video: https://lumalabs.ai/news/introducing-modify-video
- Luma Ray3.2 Controls: https://lumalabs.ai/learning-center/articles/ray-3-2-controls-and-workflows-in-depth