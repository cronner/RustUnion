# Generates assets/rustunion.ico and assets/icon-64.png for RustUnion.
#
# The icon is an amber rounded tile with a dark bold "R", matching the logo drawn in the
# app's sidebar. Run from the repository root:
#
#   powershell.exe -NoProfile -ExecutionPolicy Bypass -File assets/make_icon.ps1
param([string]$OutDir = (Join-Path $PSScriptRoot '.'))
$ErrorActionPreference = 'Stop'
Add-Type -AssemblyName System.Drawing
Add-Type -TypeDefinition @"
using System;
using System.Collections.Generic;
using System.Drawing;
using System.Drawing.Drawing2D;
using System.Drawing.Imaging;
using System.IO;
using System.Runtime.InteropServices;

public static class RustUnionIcon {
  static GraphicsPath RoundRect(RectangleF r, float radius) {
    var p = new GraphicsPath();
    float d = radius * 2f;
    p.AddArc(r.X, r.Y, d, d, 180, 90);
    p.AddArc(r.Right - d, r.Y, d, d, 270, 90);
    p.AddArc(r.Right - d, r.Bottom - d, d, d, 0, 90);
    p.AddArc(r.X, r.Bottom - d, d, d, 90, 90);
    p.CloseFigure();
    return p;
  }

  public static Bitmap Render(int size) {
    var bmp = new Bitmap(size, size, PixelFormat.Format32bppArgb);
    using (var g = Graphics.FromImage(bmp)) {
      g.SmoothingMode = SmoothingMode.AntiAlias;
      g.PixelOffsetMode = PixelOffsetMode.HighQuality;
      g.CompositingQuality = CompositingQuality.HighQuality;
      g.Clear(Color.Transparent);
      float m = size * 0.035f;
      var rect = new RectangleF(m, m, size - 2f * m, size - 2f * m);
      using (var path = RoundRect(rect, size * 0.215f)) {
        using (var fill = new LinearGradientBrush(
            new PointF(0, m), new PointF(0, size - m),
            Color.FromArgb(255, 251, 191, 36), Color.FromArgb(255, 232, 143, 8))) {
          g.FillPath(fill, path);
        }
        float penW = Math.Max(1f, size * 0.014f);
        using (var pen = new Pen(Color.FromArgb(60, 255, 244, 214), penW)) {
          pen.LineJoin = LineJoin.Round;
          g.DrawPath(pen, path);
        }
      }
      using (var gp = new GraphicsPath()) {
        float em = size * 0.68f;
        gp.AddString("R", new FontFamily("Segoe UI"), (int)FontStyle.Bold, em,
            new PointF(0, 0), StringFormat.GenericTypographic);
        var b = gp.GetBounds();
        float tx = (size - b.Width) / 2f - b.X;
        float ty = (size - b.Height) / 2f - b.Y;
        using (var mtx = new Matrix()) {
          mtx.Translate(tx, ty);
          gp.Transform(mtx);
        }
        using (var ink = new SolidBrush(Color.FromArgb(255, 20, 28, 38))) {
          g.FillPath(ink, gp);
        }
      }
    }
    bmp.SetResolution(96f, 96f);
    return bmp;
  }

  static byte[] PngBytes(Bitmap bmp) {
    using (var ms = new MemoryStream()) {
      bmp.Save(ms, ImageFormat.Png);
      return ms.ToArray();
    }
  }

  static byte[] DibBytes(Bitmap bmp) {
    int w = bmp.Width, h = bmp.Height;
    var data = bmp.LockBits(new Rectangle(0, 0, w, h), ImageLockMode.ReadOnly,
        PixelFormat.Format32bppArgb);
    byte[] pixels = new byte[data.Stride * h];
    Marshal.Copy(data.Scan0, pixels, 0, pixels.Length);
    bmp.UnlockBits(data);
    int xorSize = w * h * 4;
    int maskStride = ((w + 31) / 32) * 4;
    int maskSize = maskStride * h;
    using (var ms = new MemoryStream()) {
      using (var bw = new BinaryWriter(ms)) {
        bw.Write(40); bw.Write(w); bw.Write(h * 2); bw.Write((short)1); bw.Write((short)32);
        bw.Write(0); bw.Write(xorSize + maskSize); bw.Write(0); bw.Write(0); bw.Write(0);
        bw.Write(0);
        for (int y = h - 1; y >= 0; y--) {
          int row = y * data.Stride;
          for (int x = 0; x < w; x++) {
            bw.Write(pixels[row + x * 4 + 0]);
            bw.Write(pixels[row + x * 4 + 1]);
            bw.Write(pixels[row + x * 4 + 2]);
            bw.Write(pixels[row + x * 4 + 3]);
          }
        }
        bw.Write(new byte[maskSize]);
      }
      return ms.ToArray();
    }
  }

  // Writes a multi-size .ico: 32-bit DIB entries up to 128 pixels (best compatibility) and a
  // PNG-compressed entry for 256 pixels (standard since Windows Vista).
  public static void WriteIco(string path, int[] sizes) {
    var datas = new List<byte[]>();
    foreach (int s in sizes) {
      using (var bmp = Render(s)) {
        datas.Add(s >= 256 ? PngBytes(bmp) : DibBytes(bmp));
      }
    }
    using (var fs = File.Create(path))
    using (var bw = new BinaryWriter(fs)) {
      bw.Write((short)0);
      bw.Write((short)1);
      bw.Write((short)sizes.Length);
      int offset = 6 + 16 * sizes.Length;
      for (int i = 0; i < sizes.Length; i++) {
        int s = sizes[i];
        bw.Write((byte)(s >= 256 ? 0 : s));
        bw.Write((byte)(s >= 256 ? 0 : s));
        bw.Write((byte)0);
        bw.Write((byte)0);
        bw.Write((short)1);
        bw.Write((short)32);
        bw.Write(datas[i].Length);
        bw.Write(offset);
        offset += datas[i].Length;
      }
      for (int i = 0; i < sizes.Length; i++) {
        bw.Write(datas[i]);
      }
    }
  }
}
"@ -ReferencedAssemblies System.Drawing

if (-not (Test-Path $OutDir)) { New-Item -ItemType Directory -Path $OutDir | Out-Null }
$ico = Join-Path $OutDir 'rustunion.ico'
[RustUnionIcon]::WriteIco($ico, [int[]](16, 20, 24, 32, 40, 48, 64, 128, 256))
$bmp = [RustUnionIcon]::Render(64)
$bmp.Save((Join-Path $OutDir 'icon-64.png'), [System.Drawing.Imaging.ImageFormat]::Png)
$bmp.Dispose()
Write-Output "Wrote $ico and icon-64.png in $OutDir"
