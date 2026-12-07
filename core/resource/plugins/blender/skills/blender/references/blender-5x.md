# Blender 5.x API 陷阱

只记会让人“以为写对了但结果不对”的点。

## enum 不要写死

渲染引擎、图片格式等 enum 在不同小版本会变。先读 RNA：

```python
prop = bpy.types.RenderSettings.bl_rna.properties["engine"]
valid = {i.identifier for i in prop.enum_items}
if "BLENDER_EEVEE_NEXT" in valid:
    scene.render.engine = "BLENDER_EEVEE_NEXT"
else:
    scene.render.engine = "BLENDER_EEVEE"
```

直接赋一个不存在的 identifier 会抛 `TypeError`，而不是静默忽略。

## 视频输出多一层 media_type

Blender 5.3 起：先 `image_settings.media_type = "VIDEO"`，再 `file_format = "FFMPEG"`。
顺序反了会报错。

## Action 是 layered / slotted

5.x 的 `Action` 不再是平的 `action.fcurves`。遍历顺序：

```python
for layer in action.layers:
    for strip in layer.strips:
        for bag in strip.channelbags:
            for fcurve in bag.fcurves:
                ...
```

直接 `action.fcurves` 在 5.x 上可能不存在或为空。读关键帧前先确认结构。

## 材质走节点

`material.diffuse_color` 只影响 viewport 的实体色，不影响渲染。渲染要改
Principled BSDF 的输入：

```python
mat = bpy.data.materials.new("PV_MAT")
mat.use_nodes = True
bsdf = next(n for n in mat.node_tree.nodes if n.type == "BSDF_PRINCIPLED")
bsdf.inputs["Base Color"].default_value = (0.5, 0.5, 0.5, 1.0)
```

## world_to_camera_view 做数值校验

构图不能只靠“截图看起来还行”：

```python
from bpy_extras.object_utils import world_to_camera_view

co = world_to_camera_view(scene, cam_obj, target_world_pos)
# co.x / co.y ∈ [0,1] 才算在画幅内；co.z 是到相机的深度
```

主体出画时 `co.x` 或 `co.y` 会落在区间外。用它检查头、手、关键道具，比反复
挪相机再截图快得多。

## hide_render 是逐对象

`hide_render` 不会从父 Empty 传给子 mesh。想整组隐藏，必须列出所有子对象，或
用 collection 级切换。遗留的 `hide_render=True` 会让下一镜莫名少一个对象。

## 改完要更新 depsgraph

改 transform / 父子关系后，投影与距离计算前先：

```python
bpy.context.view_layer.update()
```

否则 `world_to_camera_view` 与 `matrix_world` 可能是旧值。

## 父子关系与缩放

子对象继承父对象的 scale。父节点用 mesh 且 scale≠1 时，子对象会被缩小或拉伸。
需要挂点时用 Empty，scale=(1,1,1)。

## 机位侧与画面左右

不要按世界 X 正负判断“画面左/右”。先确定相机朝向，再通过
`world_to_camera_view` 看目标落在 x 的哪一侧。人物转身后同一世界坐标会换到画面
的另一边。

## 相机指向

`direction.to_track_quat("-Z", "Y")` 让相机看向目标，但目标可能在相机背后。
赋值前先检查 `(target - cam.location).dot(cam_direction) > 0`。
