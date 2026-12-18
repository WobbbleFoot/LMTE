//! Vulkan drivers LMTE does not load (owner decision, 2026-12-18).
//!
//! When GTK creates its Vulkan instance, the Vulkan loader opens every
//! installed driver (ICD), whatever GPUs the machine has: on the T480 that is
//! RADV and NVK as well as Intel's driver, each with its own libraries and
//! relocations. Before GTK starts, LMTE sets `VK_LOADER_DRIVERS_DISABLE` to
//! the drivers of GPU vendors that are absent from `/sys/class/drm`, so the
//! loader never opens them. GTK still picks its renderer as usual.
//!
//! It is set only when the user chose nothing: with any Vulkan loader
//! variable already set ([`LOADER_VARS`]), LMTE leaves the environment
//! alone. It is also left alone when a card's vendor cannot be read or is
//! not known (a system-on-chip GPU, a new vendor): disabling a driver that
//! machine needs would cost GTK its Vulkan renderer. Applications LMTE
//! launches (link handlers) do not inherit LMTE's value
//! ([`clean_launch_env`]).
//!
//! Software drivers (lavapipe, SwiftShader) are disabled too when the
//! machine has a GPU with a Vulkan driver of its own: GTK draws on the GPU,
//! and if that driver fails GTK falls back to OpenGL, not to a CPU
//! rasterizer. Without such a GPU they are kept.

use std::ffi::OsStr;
use std::path::Path;
use std::sync::OnceLock;

use gtk::gio;
use gtk::prelude::*;
use gtk4 as gtk;

/// The variable LMTE sets.
pub const DISABLE_VAR: &str = "VK_LOADER_DRIVERS_DISABLE";

/// Vulkan loader variables that choose drivers. When any is set, the user
/// (or their launcher) chose, and LMTE sets nothing.
pub const LOADER_VARS: [&str; 5] = [
    "VK_LOADER_DRIVERS_SELECT",
    "VK_LOADER_DRIVERS_DISABLE",
    "VK_DRIVER_FILES",
    "VK_ICD_FILENAMES",
    "VK_ADD_DRIVER_FILES",
];

/// Where the kernel lists display devices.
pub const DRM_DIR: &str = "/sys/class/drm";

/// PCI vendor ids.
const INTEL: u16 = 0x8086;
const AMD: u16 = 0x1002;
const NVIDIA: u16 = 0x10de;
const VIRTIO: u16 = 0x1af4;
const MICROSOFT: u16 = 0x1414;
const QUALCOMM: u16 = 0x5143;
const ARM: u16 = 0x13b5;
const APPLE: u16 = 0x106b;
const IMAGINATION: u16 = 0x1010;
const BROADCOM: u16 = 0x14e4;

/// One Vulkan driver, by the start of its manifest's file name (the loader
/// matches `VK_LOADER_DRIVERS_DISABLE` globs against that name, and allows a
/// `*` only at the start or the end), and the GPU vendors it drives. No
/// vendor: a software driver.
struct Driver {
    manifest: &'static str,
    vendors: &'static [u16],
}

/// Mesa's drivers and the vendors' own, by manifest name
/// (`/usr/share/vulkan/icd.d/<name>.json`, `<name>.x86_64.json` on Debian and
/// Fedora, `<name>64.json` for AMDVLK).
const DRIVERS: &[Driver] = &[
    Driver {
        manifest: "intel_icd",
        vendors: &[INTEL],
    },
    Driver {
        manifest: "intel_hasvk_icd",
        vendors: &[INTEL],
    },
    Driver {
        manifest: "radeon_icd",
        vendors: &[AMD],
    },
    Driver {
        manifest: "amd_icd",
        vendors: &[AMD],
    },
    Driver {
        manifest: "amd_pro_icd",
        vendors: &[AMD],
    },
    Driver {
        manifest: "nouveau_icd",
        vendors: &[NVIDIA],
    },
    Driver {
        manifest: "nvidia_icd",
        vendors: &[NVIDIA],
    },
    Driver {
        manifest: "virtio_icd",
        vendors: &[VIRTIO],
    },
    Driver {
        manifest: "dzn_icd",
        vendors: &[MICROSOFT],
    },
    Driver {
        manifest: "freedreno_icd",
        vendors: &[QUALCOMM],
    },
    Driver {
        manifest: "panfrost_icd",
        vendors: &[ARM],
    },
    Driver {
        manifest: "asahi_icd",
        vendors: &[APPLE],
    },
    Driver {
        manifest: "powervr_mesa_icd",
        vendors: &[IMAGINATION],
    },
    Driver {
        manifest: "broadcom_icd",
        vendors: &[BROADCOM],
    },
    Driver {
        manifest: "lvp_icd",
        vendors: &[],
    },
    Driver {
        manifest: "vk_swiftshader_icd",
        vendors: &[],
    },
];

/// Display devices with no Vulkan driver at all (server BMCs and the
/// virtual VGA of virtual machines): known, and they need nothing.
const NO_VULKAN: &[u16] = &[
    0x1a03, // ASPEED
    0x102b, // Matrox
    0x1234, // QEMU standard VGA (bochs)
    0x1b36, // Red Hat QXL
    0x15ad, // VMware SVGA
    0x1013, // Cirrus Logic
];

/// The PCI vendor of every `card<N>` in `drm`. `None` when there is no
/// card, or a card's vendor cannot be read (a platform device, as on
/// systems-on-chip, has no `device/vendor`): then nothing is disabled.
pub fn gpu_vendors(drm: &Path) -> Option<Vec<u16>> {
    let mut vendors = Vec::new();
    for entry in std::fs::read_dir(drm).ok()? {
        let entry = entry.ok()?;
        if !is_card(&entry.file_name()) {
            continue;
        }
        let text = std::fs::read_to_string(entry.path().join("device/vendor")).ok()?;
        let hex = text.trim().strip_prefix("0x")?;
        vendors.push(u16::from_str_radix(hex, 16).ok()?);
    }
    if vendors.is_empty() {
        return None;
    }
    vendors.sort_unstable();
    vendors.dedup();
    Some(vendors)
}

/// `card` followed by digits only (not `card1-eDP-1`, a connector).
fn is_card(name: &OsStr) -> bool {
    name.to_str()
        .and_then(|n| n.strip_prefix("card"))
        .is_some_and(|n| !n.is_empty() && n.bytes().all(|b| b.is_ascii_digit()))
}

/// The `VK_LOADER_DRIVERS_DISABLE` value for a machine whose GPUs have
/// these vendors: every listed driver none of them needs, as `name*` globs.
/// `None` when a vendor is not known (nothing is disabled then) or nothing
/// would be.
pub fn disable_value(vendors: &[u16]) -> Option<String> {
    let known = |v: &u16| NO_VULKAN.contains(v) || DRIVERS.iter().any(|d| d.vendors.contains(v));
    if vendors.is_empty() || !vendors.iter().all(known) {
        return None;
    }
    let has_gpu_driver = DRIVERS
        .iter()
        .any(|d| d.vendors.iter().any(|v| vendors.contains(v)));
    let globs: Vec<String> = DRIVERS
        .iter()
        .filter(|d| {
            if d.vendors.is_empty() {
                has_gpu_driver
            } else {
                !d.vendors.iter().any(|v| vendors.contains(v))
            }
        })
        .map(|d| format!("{}*", d.manifest))
        .collect();
    (!globs.is_empty()).then(|| globs.join(","))
}

/// What LMTE sets, if anything: nothing when `is_set` reports any of
/// [`LOADER_VARS`], otherwise [`disable_value`] for the cards in `drm`.
pub fn plan(is_set: impl Fn(&str) -> bool, drm: &Path) -> Option<String> {
    if LOADER_VARS.iter().any(|v| is_set(v)) {
        return None;
    }
    disable_value(&gpu_vendors(drm)?)
}

/// The value LMTE set at start-up (`None` when it set nothing).
static SET: OnceLock<Option<String>> = OnceLock::new();

/// Sets `VK_LOADER_DRIVERS_DISABLE` for this process ([`plan`]). Call it
/// first thing in `main`, before any GLib or GTK call and before any thread
/// exists. Later calls do nothing.
pub fn limit_drivers() {
    if SET.get().is_some() {
        return;
    }
    let value = plan(|v| std::env::var_os(v).is_some(), Path::new(DRM_DIR));
    if let Some(v) = &value {
        set_env(DISABLE_VAR, v);
    }
    let _ = SET.set(value);
}

/// `std::env::set_var`, which edition 2024 makes `unsafe` because another
/// thread reading the environment at the same time is undefined behaviour.
#[allow(unsafe_code)]
fn set_env(name: &str, value: &str) {
    // SAFETY: called only from `limit_drivers`, the first statement of
    // `main` after the start-up clock is read. No other thread exists yet:
    // Rust starts none before `main`, LMTE starts none before this, and the
    // C libraries' load-time constructors (GLib, GObject, GTK) start none.
    // So nothing can read or write the environment concurrently.
    unsafe { std::env::set_var(name, value) };
}

/// What [`limit_drivers`] set, for the start-up trace.
pub fn set_value() -> Option<&'static str> {
    SET.get().and_then(|v| v.as_deref())
}

/// Removes LMTE's own `VK_LOADER_DRIVERS_DISABLE` from what `context` gives
/// a launched application, which must see the user's Vulkan setup, not
/// LMTE's. A value the user set themselves is passed on.
pub fn clean_launch_env(context: &impl IsA<gio::AppLaunchContext>) {
    clean_launch_env_for(context, set_value());
}

pub(crate) fn clean_launch_env_for(context: &impl IsA<gio::AppLaunchContext>, ours: Option<&str>) {
    if ours.is_some() {
        context.unsetenv(DISABLE_VAR);
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::testutil::TempDir;

    /// A fake `/sys/class/drm` with `card<N>/device/vendor` for each entry
    /// (`None`: a card with no vendor file), plus connector entries.
    fn drm(cards: &[Option<&str>]) -> TempDir {
        let dir = TempDir::new("drm");
        for (i, vendor) in cards.iter().enumerate() {
            let dev = dir.path().join(format!("card{i}/device"));
            std::fs::create_dir_all(&dev).unwrap();
            if let Some(v) = vendor {
                std::fs::write(dev.join("vendor"), format!("{v}\n")).unwrap();
            }
            // Connectors and render nodes are not cards.
            let conn = dir.path().join(format!("card{i}-eDP-1/device"));
            std::fs::create_dir_all(&conn).unwrap();
            std::fs::write(conn.join("vendor"), "0x9999\n").unwrap();
        }
        std::fs::create_dir_all(dir.path().join("renderD128")).unwrap();
        std::fs::write(dir.path().join("version"), "drm 1.1.0 20060810\n").unwrap();
        dir
    }

    fn globs(v: &str) -> Vec<&str> {
        v.split(',').collect()
    }

    /// The T480 (one Intel card): AMD, NVIDIA, the SoC drivers and the
    /// software drivers go; both Intel drivers stay.
    #[test]
    fn an_intel_laptop_keeps_only_intel() {
        let d = drm(&[Some("0x8086")]);
        assert_eq!(gpu_vendors(d.path()), Some(vec![INTEL]));
        let v = plan(|_| false, d.path()).expect("something to disable");
        let g = globs(&v);
        for kept in ["intel_icd*", "intel_hasvk_icd*"] {
            assert!(!g.contains(&kept), "{kept} disabled: {v}");
        }
        for gone in [
            "radeon_icd*",
            "amd_icd*",
            "nouveau_icd*",
            "nvidia_icd*",
            "virtio_icd*",
            "freedreno_icd*",
            "lvp_icd*",
            "vk_swiftshader_icd*",
        ] {
            assert!(g.contains(&gone), "{gone} kept: {v}");
        }
        // Every glob is a manifest-name prefix: the loader takes `*` only at
        // the ends.
        for glob in g {
            assert!(glob.ends_with('*') && !glob[..glob.len() - 1].contains('*'));
        }
    }

    #[test]
    fn every_present_vendor_keeps_its_drivers() {
        // Intel and NVIDIA (a hybrid laptop).
        let v = disable_value(&[INTEL, NVIDIA]).unwrap();
        let g = globs(&v);
        for kept in ["intel_icd*", "nouveau_icd*", "nvidia_icd*"] {
            assert!(!g.contains(&kept), "{kept}: {v}");
        }
        assert!(g.contains(&"radeon_icd*") && g.contains(&"lvp_icd*"));
        // AMD only: RADV, AMDVLK and AMDGPU-PRO stay.
        let v = disable_value(&[AMD]).unwrap();
        for kept in ["radeon_icd*", "amd_icd*", "amd_pro_icd*"] {
            assert!(!globs(&v).contains(&kept), "{kept}: {v}");
        }
        assert!(globs(&v).contains(&"intel_icd*"));
    }

    /// A machine whose only display needs no Vulkan driver (a server BMC, a
    /// VM's plain VGA) keeps the software drivers: they are its only Vulkan.
    #[test]
    fn software_drivers_stay_without_a_gpu_driver() {
        let v = disable_value(&[0x1a03]).unwrap();
        assert!(!globs(&v).contains(&"lvp_icd*"), "{v}");
        assert!(globs(&v).contains(&"intel_icd*"));
        // A virtio GPU has Venus: software drivers go.
        let v = disable_value(&[VIRTIO]).unwrap();
        assert!(globs(&v).contains(&"lvp_icd*") && !globs(&v).contains(&"virtio_icd*"));
    }

    /// Anything unknown and nothing is disabled.
    #[test]
    fn unknown_or_unreadable_vendors_disable_nothing() {
        assert_eq!(disable_value(&[INTEL, 0x1ed5]), None, "an unknown vendor");
        assert_eq!(disable_value(&[]), None);
        // A platform GPU (no vendor file) next to a PCI one.
        let d = drm(&[Some("0x8086"), None]);
        assert_eq!(gpu_vendors(d.path()), None);
        assert_eq!(plan(|_| false, d.path()), None);
        // Garbage in the vendor file.
        let d = drm(&[Some("intel")]);
        assert_eq!(gpu_vendors(d.path()), None);
        // No cards, or no folder.
        let d = drm(&[]);
        assert_eq!(gpu_vendors(d.path()), None);
        assert_eq!(gpu_vendors(&d.path().join("missing")), None);
    }

    /// Any Vulkan loader variable the user set, even empty, wins.
    #[test]
    fn a_users_loader_variable_wins() {
        let d = drm(&[Some("0x8086")]);
        assert!(plan(|_| false, d.path()).is_some());
        for var in LOADER_VARS {
            assert_eq!(plan(|v| v == var, d.path()), None, "{var}");
        }
        assert!(plan(|v| v == "VK_LOADER_DEBUG", d.path()).is_some());
    }

    #[test]
    fn cards_are_card_and_digits() {
        for yes in ["card0", "card1", "card12"] {
            assert!(is_card(OsStr::new(yes)), "{yes}");
        }
        for no in ["card", "card1-eDP-1", "renderD128", "version", "cardx"] {
            assert!(!is_card(OsStr::new(no)), "{no}");
        }
    }

    /// The launched application's environment: LMTE's value is removed, a
    /// user's is passed on.
    #[test]
    fn launched_applications_do_not_inherit_lmtes_value() {
        let with = |ours: Option<&str>| {
            let ctx = gio::AppLaunchContext::new();
            ctx.setenv(DISABLE_VAR, "radeon_icd*");
            clean_launch_env_for(&ctx, ours);
            ctx.environment().iter().any(|e| {
                e.to_str()
                    .is_some_and(|e| e.starts_with("VK_LOADER_DRIVERS_DISABLE="))
            })
        };
        assert!(!with(Some("radeon_icd*")), "LMTE's value reached the child");
        assert!(with(None), "the user's own value was dropped");
    }
}
