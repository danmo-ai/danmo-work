# 场景操控

原则：**小补丁、可复核、不依赖上一轮残留状态**。

## 先读后写

```
get_addon_status  → 连接是否成立
get_scene_info    → 有哪些对象、集合、相机、材质
look(viewport)    → 现在长什么样
```

在不知道场景现状时不要创建同名对象，也不要假设上一轮留下的对象还在原处。

## 命名与组织结构

- 集合：`ENV`（环境体块）、`PROPS`（道具）、`CHARS_<Name>`（角色）、`CAMS`、`LIGHTS`。
- 对象：`ENV_*`、`PROP_*`、`CHR_<Name>_*`、`Cam_<ShotID>`、`Target_<ShotID>`。
- 名字稳定，后续重编译按名字找，不按创建顺序。

稳定名字不是洁癖：重排镜头、只重渲某一镜、脚本化校验都依赖它。

## 体块与尺寸

- 尺寸写进 mesh data，或创建后 `bpy.ops.object.transform_apply(scale=True)`。
- 需要挂子物体时，父节点用 **scale=(1,1,1) 的 Empty**。
- 反例：把 `scale=(0.09,0.08,0.11)` 的手部 mesh 当父节点，子道具会继承缩小到几乎不可见。
- 角色统一标准身高模板；不要靠单镜临时缩放补救比例。

## 相机与目标

- 每镜一个 `Cam_<ShotID>` + 一个 `Target_<ShotID>`，用 Track To 约束或
  `to_track_quat("-Z","Y")` 对准目标。
- 先定机位侧与人物朝向，再判断画面左右。不要只按世界 X 正负猜“画面左/右”。
- 焦距按景别选，写进相机 `lens`，不要靠在世界空间挪相机来“看起来差不多”。

## 显隐与曝光

- `hide_render` 是**逐对象**属性。隐藏父 Empty 不会连带隐藏子 mesh。
- 需要整组隐藏时，或显式列出所有子对象，或切换到专用 collection 并一起切换。
- 灯光能量、世界环境、曝光（`scene.view_settings.exposure`）属于镜头状态，
  不能假设上一镜的值还合适。

## 最小补丁写法

```python
import bpy

# 只做一件事，并立刻可查
cam = bpy.data.cameras.get("Cam_S001")
assert cam is not None, "Cam_S001 missing"
cam.lens = 40
print("lens", cam.lens)
```

- 用 `get()` + `assert`，不要在对象不存在时静默创建。
- 打印出改后的值；`execute_blender_code` 的返回内容要能用于复核。
- 一次补丁只改一类属性。批量改完再统一 `bpy.context.view_layer.update()` 并复核。

## 改完必须复核

| 改了什么 | 怎么验 |
|---|---|
| 对象位置/尺寸 | `get_scene_info` 读回 transform |
| 相机/构图 | `look(camera)` + `world_to_camera_view` 数值 |
| 显隐 | `look` 前后对比，或列出 `hide_render` |
| 父子关系 | 读子对象 `matrix_world` 的缩放是否为 1 |
| 材质 | `look(material 或 rendered)` |

`execute_blender_code` 返回成功只表示代码执行了。它不表示对象在画幅内、不表示
没有穿模、不表示曝光可读。

## 保存

- 批量改动前先 `bpy.ops.wm.save_as_mainfile(filepath=...)` 到新文件名。
- 不覆盖用户原始 `.blend`。
- 长渲染前保存，记录帧范围、样本、分辨率、输出路径。
