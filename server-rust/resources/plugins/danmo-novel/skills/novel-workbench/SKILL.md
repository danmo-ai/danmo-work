---
name: novel-workbench
source: builtin
description: >-
  在丹墨小说工作台中维护长篇书籍、大纲和章节。用于新书、续写、润色、
  大纲与一致性检查；只使用项目文件和项目表格，不依赖 Danmo Novel MCP。
license: MIT
metadata:
  author: danmo
  version: "1.0.0"
  category: creative
---

# Novel Workbench

需要本工作流时通过 `read_skill` 读取 `novel-workbench`；`read_skill` 是技能加载机制，不是业务工具，无需在技能正文中定义其语义。

## 边界

- 只使用通用文件工具与通用表格工具。不得调用 MCP，也不得创建 Jobs、AgentRuns 或小说领域私有 API。
- 不创建私有数据库，不启动 Python 服务，不新增小说专用后端。
- `novel.books` 和 `novel.chapters` 是书籍、章节索引的唯一事实来源；Markdown 是作品内容的唯一事实来源。不要在别处复制书籍列表、章节列表、正文或大纲，避免重复的镜像状态。
- 当前项目 ID、书籍 ID、章节 ID和内容路径以工作台 Composer 请求为准。

## 固定目录（不得更改）

```text
novel/<bookId>/
  book.md
  outline.md
  chapters/
    001.md
    002.md
    ...
```

章号必须转为至少三位十进制数字，路径只能是 `novel/<bookId>/chapters/NNN.md`。书籍 ID 和章节 ID分别对应 `novel.books`、`novel.chapters` 的行 key；不要根据目录里的散文件推断或重建当前选择。

## 表格

所有表格操作使用项目作用域：`scope=project`，`scopeId=<projectId>`。

`novel.books` 的 `data` 恰好表达：

```json
{"title":"书名","rootPath":"novel/<bookId>","status":"active"}
```

`novel.chapters` 的 `data` 恰好表达：

```json
{"bookId":"<bookId>","chapterNo":1,"title":"章节名","status":"draft","contentPath":"novel/<bookId>/chapters/001.md"}
```

不要把 `contentRevision`、`wordCount`、正文、大纲或文件内容写入表格。字数可由界面临时计算，不属于持久化元数据。

## 读取与修订安全

1. 先读取 `book.md`、`outline.md` 和任务相关章节，再写作；保持既有设定、人物、视角、时间线和章号。
2. 使用 `read_file` 读取文件后再调用 `write`；内置文件工具会检测本次 Turn 读取后发生的外部修改。若提示文件已变化，必须重新 `read_file` 并重新评估修改，不得换工具绕过。
3. 表格更新先用 `table_get` / `table_query` 读取，并把行顶层的 `revision` 作为 `table_upsert` 的 `baseRevision`。只有确定创建新行时才省略 `baseRevision`。
4. 文件新鲜度检查失败或表格版本冲突时保留修改，重新读取并报告冲突，交由用户决定如何合并或重试；绝不省略版本强行重试，绝不静默覆盖。
5. 表格写入成功后以结果中的新 revision 作为后续 CAS 基准。不要因为一次成功写入而假设其他文件或行的版本未变。
6. 只做请求所需修改。润色不擅自改变情节；续写不重写既有正文；一致性检查先列出问题，再做用户要求范围内的修复。

## 工作流

- **新书**：创建 `book.md`、`outline.md` 与 `novel.books` 行，`rootPath` 固定为 `novel/<bookId>`，初始 `status` 为 `active`。
- **新章**：使用当前最大 `chapterNo + 1`，创建对应 `NNN.md` 和 `novel.chapters` 行；chapterNo、路径和 key 必须一致。
- **完善大纲**：维护当前书的 `outline.md`，按需读取已有章节以免引入冲突；不要把大纲同步进表格。
- **续写**：读取当前章节和必要上下文，只修改当前 `contentPath`，沿用章节标题与状态；完成后明确给出写入路径和 revision。
- **润色**：保留 Markdown 结构、剧情事实、人物关系与叙事视角，只提升表达和节奏。
- **一致性**：对照 `book.md`、`outline.md` 和相关章节检查人物、设定、时间线、伏笔与章号。修复仍须先读取并通过文件新鲜度检查。
- **元数据**：仅修改 `novel.books` / `novel.chapters` 允许的字段；不要改动书籍目录或章节路径布局。

## 工作台协作

前端只通过 `composer.insert` 发起 AI 请求，并选择本技能。Agent 执行请求后应简要说明读取了哪些上下文、写入了哪些路径或表格行、表格的新 revision，以及任何未解决的冲突。不要把“已填入 Composer”误报为“已完成写作”。
