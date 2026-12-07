# 渲染与导出

目标：每镜可独立重渲、每份输出都经过 `ffprobe` 验证、坏文件不冒充成功。

## Blender 5.x 输出设置

5.3 起视频输出多了一层 `media_type`，顺序不能反：

```python
import bpy
scene = bpy.context.scene

scene.render.image_settings.media_type = "VIDEO"   # 5.3+
scene.render.image_settings.file_format = "FFMPEG"
scene.render.ffmpeg.format = "MPEG4"
scene.render.ffmpeg.codec = "H264"
scene.render.fps = 24
scene.render.resolution_x = 1280
scene.render.resolution_y = 720
scene.render.resolution_percentage = 100
```

老版本没有 `media_type`，赋值会抛错 —— 先 `hasattr` 判断，不要硬抄。引擎与格式
enum 先读 RNA 再赋值：

```python
engines = {i.identifier for i in
           bpy.types.RenderSettings.bl_rna.properties["engine"].enum_items}
```

静态 enum 列表可能不含新引擎。

## 先 PNG 序列，再编码

推荐链路：`render → PNG 序列 → ffmpeg 编码 → ffprobe 校验`。

理由：PNG 序列中断后可从断点续渲；单独一个 MP4 中断会留下没有 moov atom 的坏文件，
后续工具读不到时长与帧数。

```python
scene.render.image_settings.media_type = "IMAGE"
scene.render.image_settings.file_format = "PNG"
scene.render.filepath = "build/shots/S001/frame_"
```

编码：

```bash
ffmpeg -y -framerate 24 -i build/shots/S001/frame_%04d.png \
  -c:v libx264 -preset fast -crf 18 -pix_fmt yuv420p \
  build/shots/S001.tmp.mp4
```

## Headless 渲染

长渲染不要跑在 GUI/MCP 主线程。

```bash
blender -b scene.blend -o //build/S001/frame_ -F PNG -f 1..96
```

按镜或按分片执行，单次时长可控。多镜可以串行脚本，但每镜独立输出、独立校验。

## 校验与原子改名

```bash
ffprobe -v error -select_streams v:0 -count_frames \
  -show_entries stream=width,height,r_frame_rate,nb_read_frames \
  -of json build/shots/S001.tmp.mp4
```

- 帧数必须等于该镜的权威帧数。
- fps 必须等于 manifest 的 fps。
- 宽高必须等于 manifest 的宽高。
- 三者任一不符 → 失败，不要“差一两帧无所谓”。

校验通过后 `mv temp.mp4 S001.mp4`。先写临时文件再原子改名，保证目录里不存在
半成品。

## 硬失败信号

遇到下列任一情况按失败处理，不重试到“看起来能播”：

- `moov atom not found`
- 渲染进程消失但输出文件存在
- `nb_read_frames` 与 manifest 不符
- 分片拼接后总帧数漂移
- 编码参数（fps / 分辨率 / 像素格式）与其它镜不一致

## 分片拼接

分片必须同编码参数。先统一重编码到中间文件，再 `concat`：

```bash
ffmpeg -y -f concat -safe 0 -i shots.concat -an \
  -c:v libx264 -preset fast -crf 18 -pix_fmt yuv420p \
  -r 24 master.tmp.mp4
```

拼完再 `ffprobe` 校验总帧数，再改名 `master.mp4`。
