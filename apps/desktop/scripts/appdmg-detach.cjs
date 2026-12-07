"use strict";
// @electron-forge/maker-dmg -> electron-installer-dmg -> appdmg 0.6.6 unmounts its temporary image with
// `hdiutil detach /Volumes/<title>` and retries only on EBUSY (exit 16). hdiutil first unmounts the volume and then
// ejects the disk, so when the eject is busy (a scanner still reading the fresh image on CI runners) the mount point
// is already gone and every retry fails with "detach failed - No such file or directory" (invrnt/bento#146,
// LinusU/node-appdmg#228 and #229, unfixed upstream). Detaching the image's device node instead lets the EBUSY
// retries finish the eject; once the device node is gone the image is detached, whoever detached it.
const { execFile } = require("node:child_process");
const { existsSync } = require("node:fs");

const EBUSY = 16;
// appdmg's own budget: the first try plus 8 retries, waiting 1 s, 2 s, ... 128 s.
const MAX_ATTEMPTS = 9;

function run(command, args, cb) {
  execFile(command, args, (error, stdout) => cb(error, stdout));
}

/** `/dev/diskN` of the disk image behind a mounted volume, from `diskutil info -plist <mount point>`. */
function wholeDisk(plist) {
  const match = /<key>ParentWholeDisk<\/key>\s*<string>(disk\d+)<\/string>/u.exec(plist ?? "");
  return match ? `/dev/${match[1]}` : null;
}

/** appdmg-compatible attach/detach that remember the device of each mount point and detach by device. */
function createHdiutil({ attach, detach, run, exists, wait = setTimeout }) {
  const devices = new Map();
  return {
    attach(imagePath, cb) {
      attach(imagePath, (error, mountPath) => {
        if (error) return cb(error);
        run("diskutil", ["info", "-plist", mountPath], (infoError, plist) => {
          const device = infoError ? null : wholeDisk(plist);
          if (device) devices.set(mountPath, device);
          cb(null, mountPath);
        });
      });
    },
    detach(mountPath, cb) {
      const device = devices.get(mountPath);
      // Without a known device keep appdmg's behavior rather than guess.
      if (!device) return detach(mountPath, cb);
      let attempts = 0;
      const attempt = () => {
        attempts += 1;
        run("hdiutil", ["detach", device], (error) => {
          if (!error || !exists(device)) {
            devices.delete(mountPath);
            return cb(null);
          }
          if (error.code === EBUSY && attempts < MAX_ATTEMPTS) return wait(attempt, 1000 * 2 ** (attempts - 1));
          cb(error);
        });
      };
      attempt();
    },
  };
}

/** Patch appdmg's hdiutil module in place; appdmg.js looks attach/detach up on it at call time. */
function patchAppdmgHdiutil() {
  const hdiutil = require("appdmg/lib/hdiutil");
  if (typeof hdiutil.attach !== "function" || typeof hdiutil.detach !== "function") {
    throw new Error("appdmg/lib/hdiutil no longer exports attach/detach; review scripts/appdmg-detach.cjs");
  }
  Object.assign(hdiutil, createHdiutil({ attach: hdiutil.attach, detach: hdiutil.detach, run, exists: existsSync }));
}

module.exports = { createHdiutil, patchAppdmgHdiutil, wholeDisk };
