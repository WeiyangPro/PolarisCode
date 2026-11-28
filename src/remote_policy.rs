//! 远程连接的全局可靠性策略。
//!
//! 这些值只在建立连接或重连时读取；修改设置不会打断已经建立的连接。

use std::time::Duration;

use crate::settings::Settings;

/// 重试次数下拉项；0 表示不重连，`u32::MAX` 表示无限。
pub const RECONNECT_ATTEMPTS: [u32; 7] = [0, 1, 2, 3, 5, 10, u32::MAX];
/// 重试间隔下拉项，单位秒。
pub const RECONNECT_INTERVALS: [u64; 7] = [1, 2, 5, 10, 15, 30, 60];
/// 无限重连的存储值。
pub const RECONNECT_UNLIMITED: u32 = u32::MAX;

/// 连接保活的固定参数。
pub const KEEPALIVE_INTERVAL: Duration = Duration::from_secs(30);
/// 连续无响应后判定断开的心跳次数。
pub const KEEPALIVE_MAX_MISSES: usize = 3;
/// 保活启用时的空闲兜底。
pub const KEEPALIVE_INACTIVITY: Duration = Duration::from_secs(90);

/// 新建远程窗口时采用的策略快照。
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct RemotePolicy {
    /// 空闲时发送 SSH 心跳。
    pub keepalive: bool,
    /// 0 表示不自动重连；`u32::MAX` 表示无限重试。
    pub reconnect_attempts: u32,
    /// 每次重连前的固定等待秒数。
    pub reconnect_interval_secs: u64,
}

impl Default for RemotePolicy {
    fn default() -> Self {
        Self {
            keepalive: true,
            reconnect_attempts: 0,
            reconnect_interval_secs: 5,
        }
    }
}

impl RemotePolicy {
    /// 从持久化设置生成策略。
    pub fn from_settings(settings: &Settings) -> Self {
        Self {
            keepalive: settings.remote_keepalive,
            reconnect_attempts: settings.remote_reconnect_attempts,
            reconnect_interval_secs: settings.remote_reconnect_interval_secs.clamp(1, 300),
        }
    }

    /// 是否配置了自动重连。
    pub fn reconnect_enabled(self) -> bool {
        self.reconnect_attempts != 0
    }

    /// 最大重试次数；`None` 表示无限。
    pub fn max_attempts(self) -> Option<u32> {
        if self.reconnect_attempts == 0 || self.reconnect_attempts == RECONNECT_UNLIMITED {
            None
        } else {
            Some(self.reconnect_attempts)
        }
    }

    /// 固定的重试间隔。
    pub fn reconnect_interval(self) -> Duration {
        Duration::from_secs(self.reconnect_interval_secs.clamp(1, 300))
    }
}

#[cfg(test)]
mod tests {
    use super::{RECONNECT_UNLIMITED, RemotePolicy};
    use crate::settings::Settings;

    #[test]
    fn reconnect_zero_means_disabled_and_max_means_unlimited() {
        let off = RemotePolicy::default();
        assert!(!off.reconnect_enabled());
        assert_eq!(off.max_attempts(), None);
        let limited = RemotePolicy {
            reconnect_attempts: 3,
            ..off
        };
        assert!(limited.reconnect_enabled());
        assert_eq!(limited.max_attempts(), Some(3));
        let unlimited = RemotePolicy {
            reconnect_attempts: RECONNECT_UNLIMITED,
            ..off
        };
        assert!(unlimited.reconnect_enabled());
        assert_eq!(unlimited.max_attempts(), None);
    }

    #[test]
    fn policy_reads_settings_and_clamps_interval() {
        let settings = Settings {
            remote_keepalive: false,
            remote_reconnect_attempts: 5,
            remote_reconnect_interval_secs: 0,
            ..Settings::default()
        };
        let policy = RemotePolicy::from_settings(&settings);
        assert!(!policy.keepalive);
        assert_eq!(policy.reconnect_attempts, 5);
        assert_eq!(policy.reconnect_interval().as_secs(), 1);
    }
}
