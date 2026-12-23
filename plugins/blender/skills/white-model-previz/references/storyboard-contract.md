# 分镜合约

合约是唯一的真相来源。`ingest` 产出它，`normalize` 消费它。

## 1. 最小 JSON

```json
{
  "schema_version": "1.0",
  "project_id": "demo",
  "fps": 24,
  "width": 1280,
  "height": 720,
  "shots": [
    {
      "id": "S001",
      "source_label": "镜头1",
      "duration_frames": 96,
      "shot_size": "medium",
      "camera": {"lens_mm": 40, "height_m": 1.5, "move": "低角度手持，拍案时推近"},
      "cast": ["A"],
      "props": ["CaseFiles"],
      "action": "双手按台，拍案，右手指向大屏红点",
      "axis": {"id": "AX_A_SCREEN", "side": "A"},
      "transition_in": "open",
      "group_policy": "single_group"
    }
  ]
}
```

`duration_frames` 优先；也可用 `duration_sec`，但必须能精确落到整数帧。数组顺序
就是叙事顺序，`source_label` 不参与排序。

## 2. 每镜字段

| 字段 | 必需 | 含义 |
|---|---|---|
| `id` | 是 | 稳定镜头 ID，重命名显示编号时不变 |
| `duration_frames` | 是（或 `duration_sec`） | 权威帧数 |
| `shot_size` | 是 | wide / full / medium / close / insert |
| `camera` | 是 | `lens_mm`、`height_m`、`move`、可选 `handheld`、`focus` |
| `action` | 是 | 大动作与节拍，不写微表情制作要求 |
| `source_label` | 否 | 原始显示编号（`3A`），仅作标签 |
| `cast` | 否 | 出镜角色 ID |
| `props` | 否 | 关键道具 ID，不从括号描述猜身份 |
| `subjects` | 否 | 每人的起止 screen_side / depth / facing / gaze / hand_props |
| `axis` | 否 | `id` + `side=A/B/on_axis` |
| `enters` / `exits` | 否 | 本镜明确入/出画角色 |
| `visibility` | 否 | 本镜显隐补丁 |
| `exposure` | 否 | 本镜曝光补丁 |
| `transition_in` | 否 | `open` / `hard_cut` / `cut_on_action` / `dissolve` / `insert` |
| `group_policy` | 否 | `single_group` / `mergeable` / `critical_insert` |
| `dialogue` | 否 | 原台词与说话人，仅作节奏参考 |
| `inferred` | 否 | 由 `ingest` 写入：字段 → 推导依据 |

## 3. 实体与道具

- 角色、场景、道具使用稳定 ID；名称与描述分列。
- 括号里的描述可能串行（例如“案卷”写成工具箱、“工具箱”写成回执单），不得据
  括号猜建模对象。
- 同一角色跨镜的标准身高、左右手、道具归属必须一致。
- 新增焦点红点等临时物体要声明作用范围，避免后续重渲旧镜头时多出物件。

## 4. 必须拆开的镜头

- 正反打；
- 插入镜头（如挂钟）；
- 反应镜头；
- 像素连续、match cut、dissolve、明确出画/入画边界；
- 任何需要独立重试、独立绑定参考视频的片段。

## 5. 预演 lint

阻断：

- ID 或导出文件名重复；
- 非正整数帧数、fps/宽高非法；
- 相邻镜头的顺序/帧区间不一致；
- 应入画人物或关键道具投影出画；
- 道具持物手冲突；
- 无动机的 A/B 越轴；
- 多切点片段标为 `single_group`；
- 未声明的出画后再出现；
- 实际导出帧数与 manifest 不符。

警告：

- 手够不到目标；
- 前景遮挡主体；
- 角色比例突变；
- 单镜时长超模型能力；
- 曝光/显隐只作用于父对象、遗漏子对象；
- 字段由默认值推导（见该镜 `inferred`）。

## 6. 白模表演映射

| 分镜文本 | 白模表达 |
|---|---|
| 压怒/嗤笑/愣住 | 躯干前后倾、短暂停顿、头部大转向 |
| 指、戳、划线 | 肩—肘两段臂指向目标点，指尖大致到位 |
| 站起/蹲下/落座 | 根节点高度 + 髋膝大角度 |
| 出门/入场 | 根节点路径 + 门槛遮挡，必要时声明 exit/enter |
| 烟灰烫手 | 手臂猛缩 + 躯干后坐，不做手指抖动 |
| 笑容僵住 | 静止与视线保持，不做假表情 |

## 7. normalize 的产出

`python3 "$PREVIZ" normalize <contract> -o <manifest>` 会为每镜补：

- `ordinal`、`start_frame`、`end_frame`；
- `duration_frames` / `duration_sec`；
- `timecode_in` / `timecode_out`；
- `export_file`（`NN_ID.mp4`）。

并在顶层汇总 `total_frames`、`total_duration_sec`、`total_timecode`，以及
`assumptions[]`（从各镜 `inferred` 汇总）。

manifest 一旦生成就是渲染与切片的唯一依据；不要手工改帧号。
