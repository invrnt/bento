/**
 * Minimal tar.gz and zip writers and readers for release archives (no dependencies, no platform `tar`/`zip`).
 *
 * Writers put `source` under one top-level folder (like `tar -C parent name`), keep the permission bits and
 * record owner 0:0. Readers list entry names, which is all the release checks need.
 */

import { lstatSync, readFileSync, readlinkSync, writeFileSync } from "node:fs";
import { dirname, join, posix } from "node:path";
import { deflateRawSync, gunzipSync, gzipSync } from "node:zlib";
import { listDir, mkdirp, rmrf } from "./util.ts";

interface Entry {
  /** archive path, `/`-separated, directories end with `/` */
  name: string;
  path: string;
  kind: "file" | "dir" | "symlink";
  mode: number;
  mtime: number;
}

function walk(source: string, top: string): Entry[] {
  const entries: Entry[] = [];
  const visit = (path: string, name: string) => {
    const info = lstatSync(path);
    const mtime = Math.floor(info.mtimeMs / 1000);
    if (info.isSymbolicLink()) {
      entries.push({ name, path, kind: "symlink", mode: info.mode & 0o7777, mtime });
    } else if (info.isDirectory()) {
      entries.push({ name: `${name}/`, path, kind: "dir", mode: info.mode & 0o7777, mtime });
      for (const child of listDir(path)) visit(join(path, child), posix.join(name, child));
    } else if (info.isFile()) {
      entries.push({ name, path, kind: "file", mode: info.mode & 0o7777, mtime });
    }
  };
  visit(source, top);
  return entries;
}

// ------------------------------------------------------------------------------------------------ tar

function octal(value: number, length: number): string {
  return `${value.toString(8).padStart(length - 1, "0")}\0`;
}

function splitName(name: string): [string, string] {
  if (Buffer.byteLength(name) <= 100) return ["", name];
  for (let index = name.indexOf("/"); index >= 0; index = name.indexOf("/", index + 1)) {
    const prefix = name.slice(0, index);
    const rest = name.slice(index + 1);
    if (Buffer.byteLength(prefix) <= 155 && Buffer.byteLength(rest) <= 100 && rest) return [prefix, rest];
  }
  throw new Error(`path too long for a tar archive: ${name}`);
}

function tarHeader(entry: Entry, size: number, linkName = ""): Buffer {
  const header = Buffer.alloc(512);
  const [prefix, name] = splitName(entry.name);
  header.write(name, 0, 100, "utf8");
  header.write(octal(entry.mode, 8), 100, 8, "ascii");
  header.write(octal(0, 8), 108, 8, "ascii");
  header.write(octal(0, 8), 116, 8, "ascii");
  header.write(octal(size, 12), 124, 12, "ascii");
  header.write(octal(entry.mtime, 12), 136, 12, "ascii");
  header.write("        ", 148, 8, "ascii");
  header.write(entry.kind === "dir" ? "5" : entry.kind === "symlink" ? "2" : "0", 156, 1, "ascii");
  header.write(linkName, 157, 100, "utf8");
  header.write("ustar\0", 257, 6, "ascii");
  header.write("00", 263, 2, "ascii");
  header.write(prefix, 345, 155, "utf8");
  let sum = 0;
  for (const byte of header) sum += byte;
  header.write(`${sum.toString(8).padStart(6, "0")}\0 `, 148, 8, "ascii");
  return header;
}

/** Writes `<archive>` (.tar.gz) holding `source` as `<top>/…`. */
export function writeTarGz(source: string, archive: string, top: string): string {
  const chunks: Buffer[] = [];
  for (const entry of walk(source, top)) {
    if (entry.kind === "file") {
      const data = readFileSync(entry.path);
      chunks.push(tarHeader(entry, data.length), data, Buffer.alloc((512 - (data.length % 512)) % 512));
    } else if (entry.kind === "symlink") {
      chunks.push(tarHeader(entry, 0, readlinkSync(entry.path)));
    } else {
      chunks.push(tarHeader(entry, 0));
    }
  }
  chunks.push(Buffer.alloc(1024));
  mkdirp(dirname(archive));
  rmrf(archive);
  writeFileSync(archive, gzipSync(Buffer.concat(chunks)));
  return archive;
}

export interface ArchiveMember {
  name: string;
  isFile: boolean;
}

function cString(buffer: Buffer, start: number, length: number): string {
  const slice = buffer.subarray(start, start + length);
  const end = slice.indexOf(0);
  return slice.subarray(0, end < 0 ? slice.length : end).toString("utf8");
}

function parseOctal(buffer: Buffer, start: number, length: number): number {
  const text = cString(buffer, start, length).trim();
  return text ? Number.parseInt(text, 8) : 0;
}

function listTar(data: Buffer): ArchiveMember[] {
  const members: ArchiveMember[] = [];
  let offset = 0;
  let longName: string | null = null;
  let paxPath: string | null = null;
  while (offset + 512 <= data.length) {
    const header = data.subarray(offset, offset + 512);
    if (header.every((byte) => byte === 0)) break;
    const size = parseOctal(header, 124, 12);
    const type = String.fromCharCode(header[156] ?? 0);
    const body = data.subarray(offset + 512, offset + 512 + size);
    offset += 512 + Math.ceil(size / 512) * 512;
    if (type === "L") {
      longName = cString(body, 0, body.length);
      continue;
    }
    if (type === "x") {
      for (const record of body.toString("utf8").split("\n")) {
        const match = /^\d+ path=(.*)$/.exec(record);
        if (match) paxPath = match[1] as string;
      }
      continue;
    }
    if (type === "g") continue;
    const prefix = cString(header, 345, 155);
    const plain = cString(header, 0, 100);
    const name = paxPath ?? longName ?? (prefix ? `${prefix}/${plain}` : plain);
    longName = null;
    paxPath = null;
    members.push({ name, isFile: type === "0" || type === "\0" || type === "7" });
  }
  return members;
}

// ------------------------------------------------------------------------------------------------ zip

const CRC_TABLE = (() => {
  const table = new Uint32Array(256);
  for (let n = 0; n < 256; n++) {
    let c = n;
    for (let k = 0; k < 8; k++) c = c & 1 ? 0xedb88320 ^ (c >>> 1) : c >>> 1;
    table[n] = c >>> 0;
  }
  return table;
})();

export function crc32(data: Uint8Array): number {
  let crc = 0xffffffff;
  for (const byte of data) crc = (CRC_TABLE[(crc ^ byte) & 0xff] as number) ^ (crc >>> 8);
  return (crc ^ 0xffffffff) >>> 0;
}

function dosTime(seconds: number): [number, number] {
  const date = new Date(seconds * 1000);
  const year = Math.max(date.getFullYear(), 1980);
  const time = (date.getHours() << 11) | (date.getMinutes() << 5) | Math.floor(date.getSeconds() / 2);
  const day = ((year - 1980) << 9) | ((date.getMonth() + 1) << 5) | date.getDate();
  return [time, day];
}

/** Zips `source` with `top` as the top-level folder (files only, like Python's zip_directory). */
export function writeZip(source: string, archive: string, top: string): string {
  const locals: Buffer[] = [];
  const centrals: Buffer[] = [];
  let offset = 0;
  for (const entry of walk(source, top)) {
    if (entry.kind !== "file") continue;
    const data = readFileSync(entry.path);
    const compressed = deflateRawSync(data);
    const name = Buffer.from(entry.name, "utf8");
    const crc = crc32(data);
    const [time, day] = dosTime(entry.mtime);
    const local = Buffer.alloc(30);
    local.writeUInt32LE(0x04034b50, 0);
    local.writeUInt16LE(20, 4);
    local.writeUInt16LE(0x0800, 6); // UTF-8 names
    local.writeUInt16LE(8, 8);
    local.writeUInt16LE(time, 10);
    local.writeUInt16LE(day, 12);
    local.writeUInt32LE(crc, 14);
    local.writeUInt32LE(compressed.length, 18);
    local.writeUInt32LE(data.length, 22);
    local.writeUInt16LE(name.length, 26);
    local.writeUInt16LE(0, 28);
    const central = Buffer.alloc(46);
    central.writeUInt32LE(0x02014b50, 0);
    central.writeUInt16LE((3 << 8) | 20, 4); // made by Unix, so the permission bits survive
    central.writeUInt16LE(20, 6);
    central.writeUInt16LE(0x0800, 8);
    central.writeUInt16LE(8, 10);
    central.writeUInt16LE(time, 12);
    central.writeUInt16LE(day, 14);
    central.writeUInt32LE(crc, 16);
    central.writeUInt32LE(compressed.length, 20);
    central.writeUInt32LE(data.length, 24);
    central.writeUInt16LE(name.length, 28);
    central.writeUInt32LE(((0o100000 | entry.mode) << 16) >>> 0, 38);
    central.writeUInt32LE(offset, 42);
    locals.push(local, name, compressed);
    centrals.push(central, name);
    offset += local.length + name.length + compressed.length;
  }
  const directory = Buffer.concat(centrals);
  const end = Buffer.alloc(22);
  end.writeUInt32LE(0x06054b50, 0);
  end.writeUInt16LE(centrals.length / 2, 8);
  end.writeUInt16LE(centrals.length / 2, 10);
  end.writeUInt32LE(directory.length, 12);
  end.writeUInt32LE(offset, 16);
  mkdirp(dirname(archive));
  rmrf(archive);
  writeFileSync(archive, Buffer.concat([...locals, directory, end]));
  return archive;
}

function listZip(data: Buffer): ArchiveMember[] {
  let end = -1;
  for (let index = data.length - 22; index >= Math.max(0, data.length - 65_557); index--) {
    if (data.readUInt32LE(index) === 0x06054b50) {
      end = index;
      break;
    }
  }
  if (end < 0) throw new Error("not a zip archive");
  const count = data.readUInt16LE(end + 10);
  let offset = data.readUInt32LE(end + 16);
  const members: ArchiveMember[] = [];
  for (let index = 0; index < count; index++) {
    if (data.readUInt32LE(offset) !== 0x02014b50) throw new Error("corrupt zip central directory");
    const nameLength = data.readUInt16LE(offset + 28);
    const extraLength = data.readUInt16LE(offset + 30);
    const commentLength = data.readUInt16LE(offset + 32);
    const name = data.subarray(offset + 46, offset + 46 + nameLength).toString("utf8");
    members.push({ name, isFile: !name.endsWith("/") });
    offset += 46 + nameLength + extraLength + commentLength;
  }
  return members;
}

/** Every member of a .zip, .tar.gz or plain .tar archive. */
export function listArchive(archive: string): ArchiveMember[] {
  const data = readFileSync(archive);
  if (archive.endsWith(".zip")) return listZip(data);
  const tar = data[0] === 0x1f && data[1] === 0x8b ? gunzipSync(data) : data;
  return listTar(tar);
}
