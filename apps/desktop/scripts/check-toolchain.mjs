// Electron Forge 8 is ESM-only and requires Node.js 22.17 or newer.
const [major, minor] = process.versions.node.split(".", 2).map((part) => Number.parseInt(part, 10));
if (!Number.isInteger(major) || !Number.isInteger(minor) || major < 22 || (major === 22 && minor < 17) || major >= 26) {
  throw new Error(`Desktop packaging requires Node.js 22.17+, 23, 24, or 25; received ${process.versions.node}`);
}
