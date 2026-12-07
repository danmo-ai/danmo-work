# 不规范输入的转换与补全

分镜很少一开始就是合约。`previz.py ingest` 把常见形态转成合约，并把每一次推断
写进 `inferred`，不静默编造。

## 1. 输入形态

`ingest` 会嗅探，也可以 `--format` 显式指定：

| 形态 | 例子 | `--format` |
|---|---|---|
| 自由文本 | `镜头 1：中景，低角度，双手按台，3 秒` | `text` |
| 叙述式文本 | `先拍主角推门进来，再切到他手里的信，最后拉远` | `text` |
| CSV / TSV | 分镜表导出：场次,镜号,景别,机位,画面内容,台词,时长 | `csv` |
| Markdown 表格 | 同上，管道表格 | `mdtable` |
| 半结构 JSON | 只有 `shots[]` 和部分字段 | `json` |
| 完整合约 | 直接透传，只补派生值 | `json` |

无法判定时先打印嗅探结果再失败，不猜。

## 2. 分级补全策略

### A 级：可安全推导（直接补，记 `inferred`）

| 字段 | 规则 |
|---|---|
| `id` | 按文档顺序 `S001`、`S002`…；重名追加 `-2` |
| `source_label` | 原镜号原样保留（`3A` 不清洗） |
| `ordinal` | 数组顺序即叙事顺序 |
| `fps` | 缺省 24 |
| `width` / `height` | 缺省 1280×720 |
| `shot_size` | 从文本关键词识别；无关键词按 `medium` |
| `duration_frames` | 帧数 → 秒数 → 总时长分摊 → 景别默认；最小 24 帧 |
| `camera.lens_mm` | 按景别：wide 18 / full 24 / medium 40 / close 50 / insert 50 |
| `camera.height_m` | 默认 1.5；出现低角度/俯拍/顶拍时按关键词调整 |
| `action` | 无内容时写 `未声明动作`，并在 assumptions 标注 |
| `axis.side` | 单人 `on_axis`，多人 `A` |
| `transition_in` | 首镜 `open`，其余 `hard_cut` |
| `group_policy` | insert → `critical_insert`，其余 `single_group` |
| `export_file` | `NN_ID.mp4`（`normalize` 生成） |

**时长分摊**：只给 `--total-sec` 时，按每镜权重（台词字数 + 动作节拍词 + 景别
系数）分配，用最大余数法对齐总帧数，保证 `sum(duration_frames) == total_frames`
精确成立；不成立就 fail。

**景别关键词**：远景/大全 → wide；全景/全身 → full；中景/半身 → medium；
近景/特写/面部 → close；插入/空镜/道具 → insert。

### B 级：只在文本明确时填（否则留空 + 警告）

- `cast`、`props`、`subjects`、`enters`、`exits`、`visibility`、`exposure`。
- 不猜人物身份、不猜道具归属、不猜持物手。
- 缺就留空，并在 assumptions 写“未声明，按替身处理，未验证外形”。

### C 级：禁止推导（`ask_user` 或 fail loud）

- 同一角色在不同镜头对应不同名字；
- 道具括号描述与实体名冲突；
- 一个片段的镜数不明（“正反打”要拆几镜）；
- 持物手冲突、无动机越轴、顺序与帧区间矛盾；
- 输出损坏、帧数不符、编码参数不一致。

## 3. 输出

```bash
python3 "$PREVIZ" ingest storyboard.raw.md \
  -o build/storyboard.json \
  --review build/ingest_review.md
```

- `build/storyboard.json`：补全后的合约。
- 每镜 `inferred`: `{"duration_frames": "default:shot_size=medium", ...}`。
- 顶层 `assumptions[]`: `[{"shot_id": "S001", "field": "...", "value": ..., "reason": "..."}]`。
- `build/ingest_review.md`：按镜三列“原文 / 补全值 / 依据”，供人工确认。

`ingest` 之后必须把这些 assumptions **读回给用户**，得到确认或修正再开始建模。

## 4. 选项

| 选项 | 作用 |
|---|---|
| `--format <f>` | 显式指定输入形态 |
| `-o <path>` | 输出合约路径 |
| `--review <path>` | 输出人读复核表 |
| `--total-sec <sec>` | 只给总时长，按权重分摊 |
| `--strict` | 任何 A 级推导都变成错误，只接受显式字段 |
| `--defaults <json>` | 覆盖默认表（fps、分辨率、景别系数、焦段、时长基准） |

## 5. 默认表

`--defaults` 可覆盖，键名：

```json
{
  "fps": 24,
  "width": 1280,
  "height": 720,
  "base_duration_sec": 3.0,
  "min_frames": 24,
  "shot_size_seconds": {"wide": 3.6, "full": 3.6, "medium": 3.0, "close": 2.1, "insert": 2.1},
  "shot_size_lens": {"wide": 18, "full": 24, "medium": 40, "close": 50, "insert": 50},
  "camera_height_m": 1.5
}
```

默认值只在字段缺失时使用，且都会记进 `inferred`。

## 6. 不做的事

- 不补剧情：文本没写的调度、台词、动机、人物关系不编造。
- 不补外观：不描述脸、服装、材质。
- 不合并或拆分作者明确给出的镜头；只有在 C 级歧义时反问。
- 不把显示编号当排序依据。
