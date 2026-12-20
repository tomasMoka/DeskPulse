//! 截图历史：每次截图输出（保存 / 复制 / 贴图）留一份原图与缩略图，
//! 最多保留最近 50 条。索引与清理历史同一套写读约定：版本号、原子写、损坏即拒写。

use serde::{Deserialize, Serialize};
use std::fs;
use std::io::Cursor;
use std::path::{Path, PathBuf};
use std::time::{SystemTime, UNIX_EPOCH};

/// 索引文件的结构版本。版本不识别时不覆盖原文件。
pub const SHOTS_VERSION: u32 = 1;
/// 保留的最大条数。
pub const SHOT_LIMIT: usize = 50;
/// 原图合计的字节上限；超了先丢最旧的。
pub const SHOT_BYTES_LIMIT: u64 = 200 * 1024 * 1024;
/// 缩略图长边的像素上限。
pub const THUMB_MAX: u32 = 240;

const DIR_NAME: &str = "shots";
const INDEX_FILE: &str = "shots.json";

/// 一条历史记录。最新的排在最前。
#[derive(Clone, Serialize, Deserialize, Debug, PartialEq, Eq)]
pub struct Shot {
    pub id: String,
    /// Unix 毫秒时间戳。
    pub created_at: u64,
    pub width: u32,
    pub height: u32,
    /// 原图字节数。
    pub bytes: u64,
    /// 输出来源：`save` / `copy` / `pin`。
    #[serde(default)]
    pub source: String,
}

#[derive(Serialize, Deserialize, Default)]
struct IndexFile {
    #[serde(default)]
    version: u32,
    #[serde(default)]
    shots: Vec<Shot>,
}

fn shots_dir(data_dir: &Path) -> PathBuf {
    data_dir.join(DIR_NAME)
}

fn index_path(data_dir: &Path) -> PathBuf {
    shots_dir(data_dir).join(INDEX_FILE)
}

fn image_path(data_dir: &Path, id: &str) -> PathBuf {
    shots_dir(data_dir).join(format!("{id}.png"))
}

fn thumb_path(data_dir: &Path, id: &str) -> PathBuf {
    shots_dir(data_dir).join(format!("{id}.thumb.png"))
}

/// 只认字母数字与 `-` / `_` 的短 id，从命令传回来时先过这一关，避免拼出目录外的路径。
pub fn valid_id(id: &str) -> bool {
    !id.is_empty()
        && id.len() <= 80
        && id
            .chars()
            .all(|ch| ch.is_ascii_alphanumeric() || ch == '-' || ch == '_')
}

fn now_ms() -> u64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|elapsed| elapsed.as_millis() as u64)
        .unwrap_or(0)
}

fn read_index(data_dir: &Path) -> Option<IndexFile> {
    let text = fs::read_to_string(index_path(data_dir)).ok()?;
    serde_json::from_str(&text).ok()
}

/// 写临时文件再改名，保证读到的永远是完整文件。
fn write_atomic(path: &Path, bytes: &[u8]) -> Result<(), String> {
    let temp = path.with_extension("tmp");
    fs::write(&temp, bytes).map_err(|error| error.to_string())?;
    fs::rename(&temp, path).map_err(|error| error.to_string())
}

fn save_index(data_dir: &Path, shots: &[Shot]) -> Result<(), String> {
    let file = IndexFile {
        version: SHOTS_VERSION,
        shots: shots.to_vec(),
    };
    let body = serde_json::to_string_pretty(&file).map_err(|error| error.to_string())?;
    write_atomic(&index_path(data_dir), body.as_bytes())
}

/// 读取历史，最新的在前。文件缺失、解析失败、版本不识别，或原图已被手动删掉的条目都会被略过。
pub fn load(data_dir: &Path) -> Vec<Shot> {
    let Some(file) = read_index(data_dir) else {
        return Vec::new();
    };
    if file.version != SHOTS_VERSION {
        return Vec::new();
    }
    file.shots
        .into_iter()
        .filter(|shot| valid_id(&shot.id) && image_path(data_dir, &shot.id).is_file())
        .collect()
}

/// 从最新往旧保留到条数与字节上限，返回被丢掉的条目（调用方负责删文件）。
fn trim(shots: &mut Vec<Shot>, limit: usize, byte_limit: u64) -> Vec<Shot> {
    let mut kept = Vec::with_capacity(shots.len().min(limit));
    let mut dropped = Vec::new();
    let mut total = 0u64;
    for shot in shots.drain(..) {
        if kept.len() >= limit || (!kept.is_empty() && total + shot.bytes > byte_limit) {
            dropped.push(shot);
            continue;
        }
        total += shot.bytes;
        kept.push(shot);
    }
    *shots = kept;
    dropped
}

/// 记一条新截图。索引损坏或版本不识别时拒绝写入，避免覆盖原文件。
pub fn record(
    data_dir: &Path,
    png: &[u8],
    width: u32,
    height: u32,
    source: &str,
) -> Result<Shot, String> {
    let dir = shots_dir(data_dir);
    fs::create_dir_all(&dir).map_err(|error| error.to_string())?;
    let path = index_path(data_dir);
    let mut shots = if path.exists() {
        match read_index(data_dir) {
            Some(file) if file.version == SHOTS_VERSION => file.shots,
            Some(_) => return Err("截图历史版本不识别，已停止写入".into()),
            None => return Err("截图历史文件已损坏，已停止写入".into()),
        }
    } else {
        Vec::new()
    };
    // 原图已被手动删掉的条目没用了，顺手去掉。
    shots.retain(|shot| valid_id(&shot.id) && image_path(data_dir, &shot.id).is_file());

    let created_at = now_ms();
    let mut seq = 1;
    let id = loop {
        let candidate = format!("shot-{created_at}-{seq}");
        if !image_path(data_dir, &candidate).exists() {
            break candidate;
        }
        seq += 1;
    };
    write_atomic(&image_path(data_dir, &id), png)?;
    if let Some(thumb) = thumbnail(png, THUMB_MAX) {
        if let Err(error) = write_atomic(&thumb_path(data_dir, &id), &thumb) {
            log::warn!("写入截图缩略图失败：{error}");
        }
    }
    let shot = Shot {
        id,
        created_at,
        width,
        height,
        bytes: png.len() as u64,
        source: source.to_owned(),
    };
    shots.insert(0, shot.clone());
    let dropped = trim(&mut shots, SHOT_LIMIT, SHOT_BYTES_LIMIT);
    save_index(data_dir, &shots)?;
    for old in dropped {
        let _ = fs::remove_file(image_path(data_dir, &old.id));
        let _ = fs::remove_file(thumb_path(data_dir, &old.id));
    }
    Ok(shot)
}

/// 取某条记录的原图字节。id 必须在索引里。
pub fn image(data_dir: &Path, id: &str) -> Result<Vec<u8>, String> {
    if !valid_id(id) {
        return Err("截图编号无效".into());
    }
    if !load(data_dir).iter().any(|shot| shot.id == id) {
        return Err("这张截图已不在历史里".into());
    }
    fs::read(image_path(data_dir, id)).map_err(|_| "这张截图已不在历史里".into())
}

/// 取缩略图字节；缩略图文件缺失时用原图补生成一次。
pub fn thumb(data_dir: &Path, id: &str) -> Result<Vec<u8>, String> {
    if !valid_id(id) {
        return Err("截图编号无效".into());
    }
    if !load(data_dir).iter().any(|shot| shot.id == id) {
        return Err("这张截图已不在历史里".into());
    }
    if let Ok(bytes) = fs::read(thumb_path(data_dir, id)) {
        return Ok(bytes);
    }
    let original =
        fs::read(image_path(data_dir, id)).map_err(|_| "这张截图已不在历史里".to_owned())?;
    let thumb = thumbnail(&original, THUMB_MAX).ok_or_else(|| "无法生成缩略图".to_owned())?;
    let _ = write_atomic(&thumb_path(data_dir, id), &thumb);
    Ok(thumb)
}

/// 原图在磁盘上的路径（供「在文件夹中显示」）。
pub fn path_of(data_dir: &Path, id: &str) -> Result<PathBuf, String> {
    if !valid_id(id) {
        return Err("截图编号无效".into());
    }
    if !load(data_dir).iter().any(|shot| shot.id == id) {
        return Err("这张截图已不在历史里".into());
    }
    Ok(image_path(data_dir, id))
}

/// 删除一条记录与它的两个文件。只动 `shots/` 里的副本。
pub fn remove(data_dir: &Path, id: &str) -> Result<(), String> {
    if !valid_id(id) {
        return Err("截图编号无效".into());
    }
    let path = index_path(data_dir);
    let mut file = match (path.exists(), read_index(data_dir)) {
        (false, _) => return Err("这张截图已不在历史里".into()),
        (true, Some(file)) if file.version == SHOTS_VERSION => file,
        (true, Some(_)) => return Err("截图历史版本不识别，已停止写入".into()),
        (true, None) => return Err("截图历史文件已损坏，已停止写入".into()),
    };
    let Some(position) = file.shots.iter().position(|shot| shot.id == id) else {
        return Err("这张截图已不在历史里".into());
    };
    file.shots.remove(position);
    save_index(data_dir, &file.shots)?;
    let _ = fs::remove_file(image_path(data_dir, id));
    let _ = fs::remove_file(thumb_path(data_dir, id));
    Ok(())
}

/// 清空全部历史：删掉 `shots/` 里的文件，索引重置为空。只动我们自己的目录。
pub fn clear(data_dir: &Path) -> Result<(), String> {
    let dir = shots_dir(data_dir);
    fs::create_dir_all(&dir).map_err(|error| error.to_string())?;
    for entry in fs::read_dir(&dir).map_err(|error| error.to_string())? {
        let entry = entry.map_err(|error| error.to_string())?;
        if entry.path().is_file() {
            let _ = fs::remove_file(entry.path());
        }
    }
    save_index(data_dir, &[])
}

/// 把 PNG 缩成缩略图（长边不超过 `max`），按区域平均缩小。原图本来就不超过上限时原样返回。
pub fn thumbnail(png: &[u8], max: u32) -> Option<Vec<u8>> {
    let mut decoder = png::Decoder::new(Cursor::new(png));
    decoder.set_transformations(png::Transformations::EXPAND | png::Transformations::STRIP_16);
    let mut reader = decoder.read_info().ok()?;
    let size = reader.output_buffer_size()?;
    let mut buffer = vec![0u8; size];
    let info = reader.next_frame(&mut buffer).ok()?;
    let data = &buffer[..info.buffer_size()];
    let (width, height) = (info.width, info.height);
    if width == 0 || height == 0 {
        return None;
    }
    let rgba: Vec<u8> = match info.color_type {
        png::ColorType::Rgba => data.to_vec(),
        png::ColorType::Rgb => data
            .chunks_exact(3)
            .flat_map(|pixel| [pixel[0], pixel[1], pixel[2], 255])
            .collect(),
        png::ColorType::Grayscale => data
            .iter()
            .flat_map(|value| [*value, *value, *value, 255])
            .collect(),
        png::ColorType::GrayscaleAlpha => data
            .chunks_exact(2)
            .flat_map(|pixel| [pixel[0], pixel[0], pixel[0], pixel[1]])
            .collect(),
        png::ColorType::Indexed => return None,
    };
    if width <= max && height <= max {
        return Some(png.to_vec());
    }
    let scale = f64::from(max) / f64::from(width.max(height));
    let target_width = ((f64::from(width) * scale).round() as u32).max(1);
    let target_height = ((f64::from(height) * scale).round() as u32).max(1);
    let mut small = vec![0u8; (target_width as usize) * (target_height as usize) * 4];
    for ty in 0..target_height {
        let y0 = (ty as u64 * height as u64 / target_height as u64) as u32;
        let y1 = (((ty + 1) as u64 * height as u64 / target_height as u64) as u32).max(y0 + 1);
        for tx in 0..target_width {
            let x0 = (tx as u64 * width as u64 / target_width as u64) as u32;
            let x1 = (((tx + 1) as u64 * width as u64 / target_width as u64) as u32).max(x0 + 1);
            let mut sums = [0u64; 4];
            let mut count = 0u64;
            for y in y0..y1.min(height) {
                for x in x0..x1.min(width) {
                    let start = ((y * width + x) as usize) * 4;
                    for channel in 0..4 {
                        sums[channel] += u64::from(rgba[start + channel]);
                    }
                    count += 1;
                }
            }
            let at = ((ty * target_width + tx) as usize) * 4;
            let count = count.max(1);
            for channel in 0..4 {
                small[at + channel] = (sums[channel] / count) as u8;
            }
        }
    }
    let mut out = Vec::new();
    {
        let mut encoder = png::Encoder::new(&mut out, target_width, target_height);
        encoder.set_color(png::ColorType::Rgba);
        encoder.set_depth(png::BitDepth::Eight);
        let mut writer = encoder.write_header().ok()?;
        writer.write_image_data(&small).ok()?;
    }
    Some(out)
}

#[cfg(test)]
mod tests {
    use super::*;

    /// 生成一张纯色 PNG 作为夹具。
    fn png_bytes(width: u32, height: u32) -> Vec<u8> {
        let mut pixels = Vec::with_capacity((width * height * 4) as usize);
        for index in 0..(width * height) {
            pixels.extend_from_slice(&[(index % 251) as u8, (index % 113) as u8, 0x80, 0xff]);
        }
        let mut out = Vec::new();
        {
            let mut encoder = png::Encoder::new(&mut out, width, height);
            encoder.set_color(png::ColorType::Rgba);
            encoder.set_depth(png::BitDepth::Eight);
            let mut writer = encoder.write_header().unwrap();
            writer.write_image_data(&pixels).unwrap();
        }
        out
    }

    fn shot(id: &str, bytes: u64) -> Shot {
        Shot {
            id: id.to_owned(),
            created_at: 1,
            width: 10,
            height: 10,
            bytes,
            source: "copy".into(),
        }
    }

    #[test]
    fn record_keeps_newest_first_and_round_trips() {
        let temp = tempfile::tempdir().unwrap();
        let dir = temp.path();
        assert!(load(dir).is_empty());
        let png = png_bytes(20, 12);
        let first = record(dir, &png, 20, 12, "save").unwrap();
        let second = record(dir, &png, 20, 12, "copy").unwrap();
        let shots = load(dir);
        assert_eq!(shots.len(), 2);
        assert_eq!(shots[0].id, second.id, "最新的排最前");
        assert_eq!(shots[1].id, first.id);
        assert_eq!(shots[0].width, 20);
        assert_eq!(shots[0].bytes, png.len() as u64);
        assert_eq!(shots[0].source, "copy");
        assert!(image(dir, &first.id).is_ok());
    }

    #[test]
    fn trim_drops_oldest_over_count_and_byte_limits() {
        let mut shots = vec![shot("a", 10), shot("b", 10), shot("c", 10)];
        let dropped = trim(&mut shots, 2, 1_000);
        assert_eq!(
            shots.iter().map(|s| s.id.as_str()).collect::<Vec<_>>(),
            ["a", "b"]
        );
        assert_eq!(dropped.len(), 1);
        assert_eq!(dropped[0].id, "c");

        let mut shots = vec![shot("a", 10), shot("b", 10), shot("c", 10)];
        let dropped = trim(&mut shots, 50, 25);
        assert_eq!(
            shots.iter().map(|s| s.id.as_str()).collect::<Vec<_>>(),
            ["a", "b"]
        );
        assert_eq!(dropped[0].id, "c");

        // 单条超过字节上限时仍保留最新的一条。
        let mut shots = vec![shot("big", 100)];
        assert!(trim(&mut shots, 50, 25).is_empty());
        assert_eq!(shots.len(), 1);
    }

    #[test]
    fn record_prunes_old_entries_and_their_files() {
        let temp = tempfile::tempdir().unwrap();
        let dir = temp.path();
        let png = png_bytes(4, 4);
        let mut first = String::new();
        for _ in 0..(SHOT_LIMIT + 2) {
            let shot = record(dir, &png, 4, 4, "copy").unwrap();
            if first.is_empty() {
                first = shot.id;
            }
        }
        let shots = load(dir);
        assert_eq!(shots.len(), SHOT_LIMIT);
        assert!(!image_path(dir, &first).exists(), "最旧的条目连同文件被删");
        assert!(!thumb_path(dir, &first).exists());
        assert!(!shots.iter().any(|s| s.id == first));
    }

    #[test]
    fn load_skips_entries_whose_file_is_gone() {
        let temp = tempfile::tempdir().unwrap();
        let dir = temp.path();
        let png = png_bytes(4, 4);
        let shot = record(dir, &png, 4, 4, "save").unwrap();
        assert_eq!(load(dir).len(), 1);
        fs::remove_file(image_path(dir, &shot.id)).unwrap();
        assert!(load(dir).is_empty());
        assert!(image(dir, &shot.id).is_err());
        // 再记一条时顺手把失效条目清出索引。
        record(dir, &png, 4, 4, "save").unwrap();
        let stored: IndexFile = read_index(dir).unwrap();
        assert_eq!(stored.shots.len(), 1);
    }

    #[test]
    fn corrupt_or_unknown_index_is_never_overwritten() {
        let temp = tempfile::tempdir().unwrap();
        let dir = temp.path();
        fs::create_dir_all(shots_dir(dir)).unwrap();
        fs::write(index_path(dir), b"not json").unwrap();
        assert!(load(dir).is_empty());
        assert!(record(dir, &png_bytes(4, 4), 4, 4, "save").is_err());
        assert_eq!(fs::read(index_path(dir)).unwrap(), b"not json");

        fs::write(index_path(dir), br#"{"version":99,"shots":[]}"#).unwrap();
        assert!(load(dir).is_empty());
        assert!(record(dir, &png_bytes(4, 4), 4, 4, "save").is_err());
        assert_eq!(
            fs::read(index_path(dir)).unwrap(),
            br#"{"version":99,"shots":[]}"#
        );
    }

    #[test]
    fn remove_deletes_only_the_listed_files() {
        let temp = tempfile::tempdir().unwrap();
        let dir = temp.path();
        let keep = record(dir, &png_bytes(4, 4), 4, 4, "save").unwrap();
        let drop = record(dir, &png_bytes(4, 4), 4, 4, "copy").unwrap();
        remove(dir, &drop.id).unwrap();
        assert_eq!(load(dir).len(), 1);
        assert!(!image_path(dir, &drop.id).exists());
        assert!(image_path(dir, &keep.id).exists());
        assert_eq!(remove(dir, &drop.id).unwrap_err(), "这张截图已不在历史里");
        assert_eq!(remove(dir, "../evil").unwrap_err(), "截图编号无效");
    }

    #[test]
    fn clear_removes_every_file_and_resets_the_index() {
        let temp = tempfile::tempdir().unwrap();
        let dir = temp.path();
        record(dir, &png_bytes(8, 8), 8, 8, "save").unwrap();
        record(dir, &png_bytes(8, 8), 8, 8, "copy").unwrap();
        clear(dir).unwrap();
        assert!(load(dir).is_empty());
        assert_eq!(
            fs::read_dir(shots_dir(dir)).unwrap().count(),
            1,
            "只剩空索引"
        );
        record(dir, &png_bytes(8, 8), 8, 8, "pin").unwrap();
        assert_eq!(load(dir).len(), 1, "清空后还能继续记录");
    }

    #[test]
    fn thumbnail_is_limited_to_max_side_and_keeps_small_images() {
        let small = png_bytes(50, 40);
        assert_eq!(thumbnail(&small, THUMB_MAX).unwrap(), small);

        let large = png_bytes(480, 240);
        let thumb = thumbnail(&large, THUMB_MAX).unwrap();
        let decoder = png::Decoder::new(Cursor::new(thumb.as_slice()));
        let reader = decoder.read_info().unwrap();
        let info = reader.info();
        assert_eq!((info.width, info.height), (THUMB_MAX, THUMB_MAX / 2));
    }

    #[test]
    fn thumb_regenerates_when_missing_and_rejects_bad_ids() {
        let temp = tempfile::tempdir().unwrap();
        let dir = temp.path();
        let shot = record(dir, &png_bytes(300, 100), 300, 100, "pin").unwrap();
        fs::remove_file(thumb_path(dir, &shot.id)).unwrap();
        let bytes = thumb(dir, &shot.id).unwrap();
        assert!(thumb_path(dir, &shot.id).is_file());
        let decoder = png::Decoder::new(Cursor::new(bytes.as_slice()));
        assert_eq!(decoder.read_info().unwrap().info().width, THUMB_MAX);
        assert_eq!(thumb(dir, "nope").unwrap_err(), "这张截图已不在历史里");
        assert_eq!(thumb(dir, "a/b").unwrap_err(), "截图编号无效");
        assert!(path_of(dir, &shot.id).unwrap().is_file());
    }
}
