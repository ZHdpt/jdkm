use std::fmt::Write as _;
use std::fs;
use std::path::{Path, PathBuf};
use zhdpt_jdkm::host::{Host, Registration};

// Windows can refuse to remove read-only files when TempDir is dropped.
#[derive(Default)]
pub struct StandIns(pub Vec<(PathBuf, fs::Permissions)>);

impl StandIns {
    pub fn create(&mut self, bin: &Path) {
        fs::create_dir_all(bin).unwrap();
        for tool in ["java.exe", "javac.exe"] {
            let path = bin.join(tool);
            // Invalid executable images, also non-executable on Unix.
            fs::write(&path, b"inventory fixture").unwrap();
            let mut permissions = fs::metadata(&path).unwrap().permissions();
            self.0.push((path.clone(), permissions.clone()));
            permissions.set_readonly(true);
            fs::set_permissions(path, permissions).unwrap();
        }
    }
}

impl Drop for StandIns {
    fn drop(&mut self) {
        for (path, permissions) in self.0.drain(..) {
            let _ = fs::set_permissions(path, permissions);
        }
    }
}

#[cfg(unix)]
pub fn directory_link(parent: &Path, name: &str, target: &Path) {
    std::os::unix::fs::symlink(target, parent.join(name)).unwrap();
}

#[cfg(windows)]
pub fn directory_link(parent: &Path, name: &str, target: &Path) {
    // Try the original relative symbolic link where Developer Mode allows it.
    // All other aliases use junctions so a normal unprivileged user can test.
    if name == "jdk-current" && std::os::windows::fs::symlink_dir(target, parent.join(name)).is_ok()
    {
        return;
    }
    // Only fixed synthetic names enter the command. The temporary directory,
    // which may have spaces or shell metacharacters, is the process working dir.
    let result = std::process::Command::new("cmd.exe")
        .current_dir(parent)
        .args(["/d", "/c", "mklink", "/J", name])
        .arg(target)
        .output()
        .unwrap();
    assert!(
        result.status.success(),
        "fixture junction {name}: {result:?}"
    );
}

pub fn six_jdks(root: &Path, tools: &mut StandIns) -> Host {
    let program_files = root.join("Program Files");
    let shim = program_files.join("Common Files/Oracle/Java/javapath");
    tools.create(&shim);
    let user = root.join("user");
    let maven = root.join("apache-maven-3.9.12");
    let mut registrations = Vec::new();
    let mut xml =
        String::from("<toolchains xmlns=\"http://maven.apache.org/TOOLCHAINS/1.1.0\">\r\n");
    // Major, Java release, runtime, MSI version and display label.
    for (major, version, runtime, package, label) in [
        (8, "1.8.0_504", "1.8.0_504-b01", "8.0.504.1", "8u504-b01"),
        (11, "11.0.32.1", "11.0.32.1+1", "11.0.32.101", "11.0.32.1+1"),
        (17, "17.0.20.1", "17.0.20.1+1", "17.0.20.101", "17.0.20.1+1"),
        (21, "21.0.12", "21.0.12+7-LTS-205", "21.0.12.0", "21.0.12"),
        (25, "25.0.4.1", "25.0.4.1+1-LTS-5", "25.0.4.1", "25.0.4.1"),
        (27, "27", "27+35-2325", "27.0.0.0", "27"),
    ] {
        let (vendor, folder, publisher, display_name, maven_vendor) = if major < 21 {
            (
                "Eclipse Adoptium",
                format!("jdk-{package}-hotspot"),
                "Eclipse Adoptium",
                format!("Eclipse Temurin JDK with Hotspot {label} (x64)"),
                "Temurin",
            )
        } else {
            (
                "Java",
                format!("jdk-{version}"),
                "Oracle Corporation",
                format!("Java(TM) SE Development Kit {label} (64-bit)"),
                "Oracle Corporation",
            )
        };
        let base = program_files.join(vendor);
        let latest = base.join("latest");
        let home = base.join(&folder);
        tools.create(&home.join("bin"));
        let (arch, runtime_key) = if major == 8 {
            ("amd64", "FULL_VERSION")
        } else {
            ("x86_64", "JAVA_RUNTIME_VERSION")
        };
        fs::write(
            home.join("release"),
            format!(
                "IMPLEMENTOR=\"{publisher}\"\r\nJAVA_VERSION=\"{version}\"\r\n\
                 OS_NAME=\"Windows\"\r\nOS_ARCH=\"{arch}\"\r\n{runtime_key}=\"{runtime}\"\r\n"
            ),
        )
        .unwrap();
        registrations.push(Registration {
            product_code: format!("{{00000000-0000-0000-0000-{major:012}}}"),
            display_name,
            publisher: publisher.into(),
            version: package.into(),
            location: home,
        });
        fs::create_dir_all(&latest).unwrap();
        let name = format!("jdk-{major}");
        directory_link(&latest, &name, &Path::new("..").join(&folder));
        let alias = latest
            .join(name)
            .display()
            .to_string()
            .replace('&', "&amp;")
            .replace('<', "&lt;");
        let version_label = if major == 8 {
            "1.8".into()
        } else {
            major.to_string()
        };
        let current = if major >= 25 {
            "<current>true</current>"
        } else {
            ""
        };
        let env = if major == 27 {
            "<env>JAVA_HOME</env>"
        } else {
            ""
        };
        write!(
            xml,
            "  <toolchain><type>jdk</type><provides>{current}{env}\
              <vendor>{maven_vendor}</vendor><version>{version_label}</version>\
              <runtime.version>{runtime}</runtime.version></provides>\
              <configuration><jdkHome>{alias}</jdkHome></configuration></toolchain>\r\n"
        )
        .unwrap();
    }
    let latest = program_files.join("Java/latest");
    directory_link(&latest, "jdk-current", Path::new("jdk-27"));
    #[cfg(unix)]
    assert_eq!(
        fs::read_link(latest.join("jdk-current")).unwrap(),
        Path::new("jdk-27")
    );
    assert_eq!(
        fs::canonicalize(latest.join("jdk-current")).unwrap(),
        fs::canonicalize(program_files.join("Java/jdk-27")).unwrap()
    );
    xml.push_str("</toolchains>\r\n");
    fs::create_dir_all(user.join(".m2")).unwrap();
    fs::write(user.join(".m2/toolchains.xml"), xml).unwrap();
    fs::create_dir_all(maven.join("conf")).unwrap();
    fs::write(
        maven.join("conf/toolchains.xml"),
        "<toolchains><!-- sample --></toolchains>",
    )
    .unwrap();
    Host {
        program_files,
        registrations,
        user_home: Some(user),
        maven_homes: vec![maven],
        machine_path: vec![shim.clone()],
        process_path: vec![shim],
        ..Host::default()
    }
}
