//! 系统阈值提醒：内存使用率或启动卷使用率超过设定值时发一条通知，
//! 同一项 30 分钟内只提醒一次。判定是纯函数，通知发送由调用方负责。

use std::collections::HashMap;
use std::time::{Duration, Instant};

/// 同一项提醒的最小间隔：占用持续超标时每 30 分钟最多一条。
pub const COOLDOWN: Duration = Duration::from_secs(30 * 60);

#[derive(Clone, Copy, PartialEq, Eq, Hash, Debug)]
pub enum Kind {
    Memory,
    Disk,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Thresholds {
    pub memory_percent: u64,
    pub disk_percent: u64,
}

/// 一条待发送的提醒。`body` 直接给通知与日志使用。
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Alert {
    pub kind: Kind,
    pub percent: u64,
    pub body: String,
}

/// 0–100 的使用率，四舍五入；总量为 0 时无法计算，返回 None。
pub fn usage_percent(used: u64, total: u64) -> Option<u64> {
    (total > 0).then(|| {
        ((used as f64 / total as f64) * 100.0)
            .round()
            .clamp(0.0, 100.0) as u64
    })
}

/// 容量文案：按 1024 进制保留一位小数，例如 14.9 GB。
pub fn volume_text(bytes: u64) -> String {
    const GB: f64 = 1024.0 * 1024.0 * 1024.0;
    const MB: f64 = 1024.0 * 1024.0;
    let value = bytes as f64;
    if value >= GB {
        format!("{:.1} GB", value / GB)
    } else if value >= MB {
        format!("{:.0} MB", value / MB)
    } else {
        format!("{} KB", bytes / 1024)
    }
}

/// 判断内存与启动卷是否越过阈值；达到阈值也算超过。
pub fn evaluate(
    memory_used: u64,
    memory_total: u64,
    disk_available: u64,
    disk_total: u64,
    thresholds: &Thresholds,
) -> Vec<Alert> {
    let mut alerts = Vec::new();
    if let Some(percent) = usage_percent(memory_used, memory_total) {
        if percent >= thresholds.memory_percent {
            alerts.push(Alert {
                kind: Kind::Memory,
                percent,
                body: format!(
                    "内存使用率 {percent}%（{} / {}），超过 {}% 阈值",
                    volume_text(memory_used),
                    volume_text(memory_total),
                    thresholds.memory_percent
                ),
            });
        }
    }
    if let Some(percent) = usage_percent(disk_total.saturating_sub(disk_available), disk_total) {
        if percent >= thresholds.disk_percent {
            alerts.push(Alert {
                kind: Kind::Disk,
                percent,
                body: format!(
                    "启动卷已用 {percent}%（剩余 {} / 共 {}），超过 {}% 阈值",
                    volume_text(disk_available),
                    volume_text(disk_total),
                    thresholds.disk_percent
                ),
            });
        }
    }
    alerts
}

/// 记住每一项上次提醒的时间，冷却期内不重复。
#[derive(Default)]
pub struct AlertLog {
    last: HashMap<Kind, Instant>,
}

impl AlertLog {
    /// 到提醒间隔了吗？返回 true 并记下这次的时间。
    pub fn due(&mut self, kind: Kind, now: Instant) -> bool {
        if let Some(previous) = self.last.get(&kind) {
            if now.saturating_duration_since(*previous) < COOLDOWN {
                return false;
            }
        }
        self.last.insert(kind, now);
        true
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn usage_percent_rounds_and_rejects_empty_totals() {
        assert_eq!(usage_percent(85, 100), Some(85));
        assert_eq!(usage_percent(1, 3), Some(33));
        assert_eq!(usage_percent(0, 0), None);
    }

    #[test]
    fn evaluate_triggers_at_or_above_the_threshold() {
        let thresholds = Thresholds {
            memory_percent: 85,
            disk_percent: 90,
        };
        let memory = evaluate(85, 100, 200, 1_000, &thresholds);
        assert_eq!(memory.len(), 1, "恰好等于阈值也提醒");
        assert_eq!(memory[0].kind, Kind::Memory);
        assert!(memory[0].body.contains("85%"));

        let none = evaluate(84, 100, 200, 1_000, &thresholds);
        assert!(none.is_empty(), "未到阈值不提醒");

        let disk = evaluate(10, 100, 50, 1_000, &thresholds);
        assert_eq!(disk.len(), 1);
        assert_eq!(disk[0].kind, Kind::Disk);
        assert_eq!(disk[0].percent, 95);
        assert!(disk[0].body.contains("剩余"));
    }

    #[test]
    fn both_alerts_can_fire_together() {
        let thresholds = Thresholds {
            memory_percent: 50,
            disk_percent: 50,
        };
        let alerts = evaluate(60, 100, 90, 200, &thresholds);
        assert_eq!(alerts.len(), 2);
        assert_eq!(alerts[0].kind, Kind::Memory);
        assert_eq!(alerts[1].kind, Kind::Disk);
    }

    #[test]
    fn cooldown_blocks_repeats_for_thirty_minutes() {
        let mut log = AlertLog::default();
        let start = Instant::now();
        assert!(log.due(Kind::Memory, start));
        assert!(!log.due(Kind::Memory, start + Duration::from_secs(29 * 60)));
        assert!(log.due(Kind::Memory, start + COOLDOWN));
        assert!(log.due(Kind::Disk, start), "不同项互不影响");
    }

    #[test]
    fn volume_text_uses_one_decimal_for_gigabytes() {
        assert_eq!(
            volume_text(14 * 1024 * 1024 * 1024 + 900 * 1024 * 1024),
            "14.9 GB"
        );
        assert_eq!(volume_text(512 * 1024 * 1024), "512 MB");
        assert_eq!(volume_text(2048), "2 KB");
    }
}
