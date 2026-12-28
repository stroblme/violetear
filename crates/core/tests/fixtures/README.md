# Fixtures

Most sidecars here were written for violetear after what each tool's code or files show, with made-up values, and are under violetear's own licence.
`darktable.xmp`, `darktable-gps.xmp`, `digikam-gps.xmp`, `digikam-labels.xmp`, `exiftool.xmp` and `lightroom-cr3.xmp` are such files, where `darktable.xmp` keeps the title, caption, tags and file name of an earlier sample from darktable's tests, as ours read them, and `IMG_0104.JPG` comes from the library generator in `crates/core/examples/gen-library`.

`content/` holds the stand-in for content search's model, whose three files `build-aux/content-standin.py` makes, and `onnxruntime.i8`, the vectors ONNX Runtime 1.32 answers with on the real model for the picture and the three texts of the ignored test in `content.rs`, in that order.

Three were collected from other projects.

- `digikam.xmp` is `xmp/digikam-example.xmp` of [metadata-extractor-images](https://github.com/drewnoakes/metadata-extractor-images) without its place and rights, whose README lets anyone use the files however they wish.
- `photoshop.xmp` is `t/images/XMP.xmp` of [ExifTool](https://github.com/exiftool/exiftool), copyright Phil Harvey, under the same terms as Perl, of which violetear takes the GPL.
- `lightroom.xmp` is `testImages/XMP.xmp` of [imagemeta](https://github.com/evanoberholster/imagemeta), under the MIT licence below.

```
MIT License

Copyright (c) 2019-2023 Evan Oberholster

Permission is hereby granted, free of charge, to any person obtaining a copy
of this software and associated documentation files (the "Software"), to deal
in the Software without restriction, including without limitation the rights
to use, copy, modify, merge, publish, distribute, sublicense, and/or sell
copies of the Software, and to permit persons to whom the Software is
furnished to do so, subject to the following conditions:

The above copyright notice and this permission notice shall be included in all
copies or substantial portions of the Software.

THE SOFTWARE IS PROVIDED "AS IS", WITHOUT WARRANTY OF ANY KIND, EXPRESS OR
IMPLIED, INCLUDING BUT NOT LIMITED TO THE WARRANTIES OF MERCHANTABILITY,
FITNESS FOR A PARTICULAR PURPOSE AND NONINFRINGEMENT. IN NO EVENT SHALL THE
AUTHORS OR COPYRIGHT HOLDERS BE LIABLE FOR ANY CLAIM, DAMAGES OR OTHER
LIABILITY, WHETHER IN AN ACTION OF CONTRACT, TORT OR OTHERWISE, ARISING FROM,
OUT OF OR IN CONNECTION WITH THE SOFTWARE OR THE USE OR OTHER DEALINGS IN THE
SOFTWARE.
```
