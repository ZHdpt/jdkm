//! Optional verification with a real, offline Maven installation. The only
//! generated toolchain, project and build outputs belong to a temporary root.
#![cfg(windows)]

use std::{env, fs, path::PathBuf, process::Command};
use zhdpt_jdkm::{config::Config, host, inspect, platform, toolchains};

#[test]
#[ignore = "requires non-elevated Windows, JDK 27 and 17, Maven 3.9 and cached plugins"]
fn maven_uses_generated_temurin_17_while_running_on_oracle_27() {
    // SAFETY: membership query only. Never invoke these tools from an elevated shell.
    assert_eq!(unsafe { windows_sys::Win32::UI::Shell::IsUserAnAdmin() }, 0);
    let temp = tempfile::tempdir().unwrap();
    let root = temp.path();
    let maven =
        PathBuf::from(env::var_os("JDKM_TEST_MAVEN_HOME").expect("Set JDKM_TEST_MAVEN_HOME"));
    assert!(maven.is_absolute() && maven.join("bin/m2.conf").is_file());
    let mut h = host::capture().unwrap();
    let repository = h
        .user_home
        .replace(root.to_owned())
        .unwrap()
        .join(".m2/repository");
    h.maven_homes.clear();
    let c = Config::default();
    let mut s = inspect(&c, &h);
    let jdk = |n, v: &str| {
        s.jdks
            .iter()
            .find(|j| j.vendor == v && j.major == n && j.status == "candidate" && j.alias_valid)
            .unwrap()
            .home
            .clone()
    };
    let launcher = jdk(27, "oracle");
    let compiler = jdk(17, "temurin");
    platform::managed_home(&launcher).unwrap();
    platform::managed_home(&compiler).unwrap();
    for j in &mut s.jdks {
        j.managed = j.home == compiler;
    }
    let edit = toolchains::plan(&c, &s, &[], &[(17, true)].into()).unwrap();
    assert_eq!(edit.file, root.join(".m2/toolchains.xml"));
    toolchains::apply(&edit, &root.join("backup")).unwrap();
    fs::create_dir_all(root.join("src/main/java")).unwrap();
    fs::write(
        root.join("src/main/java/Example.java"),
        "public record Example(int number) {}",
    )
    .unwrap();
    fs::write(root.join("empty-settings.xml"), "<settings/>").unwrap();
    fs::write(root.join("empty-toolchains.xml"), "<toolchains/>").unwrap();
    fs::write(root.join("pom.xml"),r#"<project xmlns="http://maven.apache.org/POM/4.0.0">
  <modelVersion>4.0.0</modelVersion>
  <groupId>local</groupId><artifactId>jdkm-check</artifactId><version>1</version>
  <build><plugins>
    <plugin><artifactId>maven-toolchains-plugin</artifactId><version>3.2.0</version>
      <configuration><toolchains><jdk><version>17</version><vendor>Temurin</vendor></jdk></toolchains></configuration>
    </plugin>
    <plugin><artifactId>maven-compiler-plugin</artifactId><version>3.14.1</version>
      <configuration><release>17</release><fork>true</fork></configuration>
    </plugin>
  </plugins></build>
</project>"#).unwrap();
    // Launch the normal Maven ClassWorlds bootstrap with a disposable home and
    // offline, read-only tail repository. Never source the user's Maven scripts.
    let mut cmd = Command::new(launcher.join("bin/java.exe"));
    for name in [
        "JAVA_TOOL_OPTIONS",
        "_JAVA_OPTIONS",
        "JDK_JAVA_OPTIONS",
        "JDK_JAVAC_OPTIONS",
        "MAVEN_ARGS",
        "MAVEN_OPTS",
    ] {
        cmd.env_remove(name);
    }
    let result = cmd
        .current_dir(root)
        .env("JAVA_HOME", &launcher)
        .arg(format!("-Duser.home={}", root.display()))
        .arg(format!("-Dmaven.repo.local.tail={}", repository.display()))
        .arg(format!(
            "-Dmaven.repo.local={}",
            root.join("repo").display()
        ))
        .arg(format!("-Dmaven.home={}", maven.display()))
        .arg(format!(
            "-Dmaven.multiModuleProjectDirectory={}",
            root.display()
        ))
        .arg(format!(
            "-Dclassworlds.conf={}",
            maven.join("bin/m2.conf").display()
        ))
        .arg("-classpath")
        .arg(maven.join("boot/*"))
        .arg("org.codehaus.plexus.classworlds.launcher.Launcher")
        .args([
            "--offline",
            "--batch-mode",
            "--show-version",
            "-s",
            "empty-settings.xml",
            "-gs",
            "empty-settings.xml",
            "-t",
            ".m2/toolchains.xml",
            "-gt",
            "empty-toolchains.xml",
            "org.apache.maven.plugins:maven-toolchains-plugin:3.2.0:toolchain",
            "org.apache.maven.plugins:maven-compiler-plugin:3.14.1:compile",
        ])
        .output()
        .unwrap();
    let log = String::from_utf8_lossy(&result.stdout);
    assert!(
        result.status.success(),
        "{log}\n{}",
        String::from_utf8_lossy(&result.stderr)
    );
    assert!(
        log.contains("Java version: 27")
            && log
                .lines()
                .any(|line| line.contains("Toolchain in maven-compiler-plugin")
                    && line.contains("jdk-17")),
        "{log}"
    );
    let class = fs::read(root.join("target/classes/Example.class")).unwrap();
    assert_eq!(&class[0..8], &[0xca, 0xfe, 0xba, 0xbe, 0, 0, 0, 61]);
}
