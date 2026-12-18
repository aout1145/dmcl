//! 游戏进程的显卡偏好：Linux 注入 PRIME 环境变量，Windows 写注册表的高性能 GPU 偏好。

use std::path::Path;

/// Linux 上优先使用独立显卡时注入的环境变量。
///
/// 先请求 Mesa 的 PRIME（AMD / Intel 开源驱动）；NVIDIA 闭源驱动加载时再追加 NVIDIA
/// PRIME Render Offload 的变量。
#[cfg(any(target_os = "linux", test))]
pub(crate) fn linux_env_vars(nvidia_driver_loaded: bool) -> Vec<(&'static str, &'static str)> {
    let mut vars = vec![("DRI_PRIME", "1")];
    if nvidia_driver_loaded {
        vars.extend([
            ("__NV_PRIME_RENDER_OFFLOAD", "1"),
            ("__GLX_VENDOR_LIBRARY_NAME", "nvidia"),
            ("__VK_LAYER_NV_optimus", "NVIDIA_only"),
        ]);
    }
    vars
}

/// 给游戏进程注入 Linux 的独显环境变量；其它平台不通过环境变量处理。
#[cfg(target_os = "linux")]
pub(crate) fn apply_process_preference(command: &mut tokio::process::Command) {
    let nvidia_driver_loaded = Path::new("/proc/driver/nvidia/version").exists();
    command.envs(linux_env_vars(nvidia_driver_loaded));
}

#[cfg(not(target_os = "linux"))]
pub(crate) fn apply_process_preference(_command: &mut tokio::process::Command) {}

/// Windows 上把本次实际启动的 Java 可执行文件登记为高性能 GPU。
///
/// 值名必须是可执行文件绝对路径；`canonicalize` 会带 `\\?\` 前缀，与 Windows 设置里的
/// 键不一致，所以只用 `absolute`。其它平台无操作。
#[cfg(windows)]
pub(crate) fn prepare_process_preference(java: &Path) -> anyhow::Result<()> {
    use anyhow::Context;
    use winreg::RegKey;
    use winreg::enums::HKEY_CURRENT_USER;

    const GPU_PREFERENCES_KEY: &str = r"Software\Microsoft\DirectX\UserGpuPreferences";

    let executable = std::path::absolute(java)?;
    let (key, _) = RegKey::predef(HKEY_CURRENT_USER)
        .create_subkey(GPU_PREFERENCES_KEY)
        .with_context(|| format!("无法打开注册表键 {GPU_PREFERENCES_KEY}"))?;
    key.set_value(executable.as_os_str(), &"GpuPreference=2;")
        .with_context(|| format!("无法写入 {}", executable.display()))?;
    Ok(())
}

#[cfg(not(windows))]
pub(crate) fn prepare_process_preference(_java: &Path) -> anyhow::Result<()> {
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn nvidia_driver_adds_prime_offload_variables() {
        let mesa = linux_env_vars(false);
        assert!(mesa.contains(&("DRI_PRIME", "1")));
        assert!(
            !mesa
                .iter()
                .any(|(key, _)| *key == "__NV_PRIME_RENDER_OFFLOAD")
        );

        let nvidia = linux_env_vars(true);
        assert!(nvidia.contains(&("DRI_PRIME", "1")));
        for expected in [
            ("__NV_PRIME_RENDER_OFFLOAD", "1"),
            ("__GLX_VENDOR_LIBRARY_NAME", "nvidia"),
            ("__VK_LAYER_NV_optimus", "NVIDIA_only"),
        ] {
            assert!(nvidia.contains(&expected));
        }
    }
}
