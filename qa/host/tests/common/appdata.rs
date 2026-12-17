use std::{env, io, path::Path, process::Command};

// 正式包也会按分钟和卸载事件写入统计。只在隔离子进程加载，不改并行测试的环境。
pub fn isolated(dir: &Path) -> io::Result<bool> {
    const ROOT: &str = "ISLAND_TEST_APPDATA";
    if let Some(root) = env::var_os(ROOT) {
        assert_eq!(Path::new(&root).parent(), Some(env::temp_dir().as_path()));
        assert_eq!(env::var_os("LOCALAPPDATA"), Some(root));
        assert!(env::var_os("ISLAND_CLOUDMUSIC_DIR").is_none());
        return Ok(true);
    }
    let out = Command::new(env::current_exe()?)
        .args(["--exact", std::thread::current().name().unwrap()])
        .env(ROOT, dir)
        .env("LOCALAPPDATA", dir)
        // 便携版日志另有独立目录，隔离安装不能继承本机播放器配置。
        .env_remove("ISLAND_CLOUDMUSIC_DIR")
        .output()?;
    assert!(
        out.status.success(),
        "{}{}",
        String::from_utf8_lossy(&out.stdout),
        String::from_utf8_lossy(&out.stderr)
    );
    Ok(false)
}
