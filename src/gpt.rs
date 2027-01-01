//! Partition table ids. Windows takes a disk offline when another one has the same ids, so a copy of the system disk
//! gets others while it is changed from the original.

use std::fs::{File, OpenOptions};
use std::io::{self, Error, Read, Seek, SeekFrom, Write};
use std::path::Path;

use crate::proto::at;

const SECTOR: u64 = 512;

/// Changes the ids of the disk and its partitions, or changes them back when it is called again.
pub fn toggle_ids(path: &Path) -> io::Result<()> {
    let mut disk = at(path, OpenOptions::new().read(true).write(true).open(path))?;
    let backup = at(path, toggle_copy(&mut disk, 1))?;
    at(path, toggle_copy(&mut disk, backup))?;
    at(path, disk.sync_all())
}

/// Changes one of the two copies of the table and returns where the other one is.
fn toggle_copy(disk: &mut File, lba: u64) -> io::Result<u64> {
    let mut header = [0; SECTOR as usize];
    disk.seek(SeekFrom::Start(lba * SECTOR))?;
    disk.read_exact(&mut header)?;
    let u32_at = |b: &[u8], i: usize| u32::from_le_bytes(b[i..i + 4].try_into().unwrap());
    let u64_at = |b: &[u8], i: usize| u64::from_le_bytes(b[i..i + 8].try_into().unwrap());
    let (header_len, count, size) =
        (u32_at(&header, 12) as usize, u32_at(&header, 80) as usize, u32_at(&header, 84) as usize);
    if &header[..8] != b"EFI PART" || !(92..=512).contains(&header_len) || count > 1024 || !(128..=4096).contains(&size)
    {
        return Err(Error::other("no usable GPT partition table"));
    }
    let entries_at = u64_at(&header, 72) * SECTOR;
    let mut entries = vec![0; count * size];
    disk.seek(SeekFrom::Start(entries_at))?;
    disk.read_exact(&mut entries)?;
    for entry in entries.chunks_exact_mut(size).filter(|e| e[..16] != [0; 16]) {
        entry[16] ^= 0x5a;
    }
    header[56] ^= 0x5a;
    header[88..92].copy_from_slice(&crc32(&entries).to_le_bytes());
    header[16..20].fill(0);
    let crc = crc32(&header[..header_len]);
    header[16..20].copy_from_slice(&crc.to_le_bytes());
    disk.seek(SeekFrom::Start(entries_at))?;
    disk.write_all(&entries)?;
    disk.seek(SeekFrom::Start(lba * SECTOR))?;
    disk.write_all(&header)?;
    Ok(u64_at(&header, 32))
}

fn crc32(data: &[u8]) -> u32 {
    !data.iter().fold(!0, |crc, &byte| {
        (0..8).fold(crc ^ u32::from(byte), |c, _| if c & 1 == 1 { (c >> 1) ^ 0xEDB8_8320 } else { c >> 1 })
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::fs;

    #[test]
    fn crc_matches_the_standard() {
        assert_eq!(crc32(b"123456789"), 0xCBF4_3926);
    }

    #[test]
    fn ids_change_and_change_back() {
        let mut image = vec![0u8; 100 * 512];
        for (lba, other, entries) in [(1u64, 99u64, 2u64), (99, 1, 66)] {
            let e = entries as usize * 512;
            image[e..e + 16].fill(1);
            image[e + 16..e + 32].fill(2);
            let entries_crc = crc32(&image[e..e + 128 * 128]);
            let h = lba as usize * 512;
            image[h..h + 8].copy_from_slice(b"EFI PART");
            image[h + 12..h + 16].copy_from_slice(&92u32.to_le_bytes());
            image[h + 24..h + 32].copy_from_slice(&lba.to_le_bytes());
            image[h + 32..h + 40].copy_from_slice(&other.to_le_bytes());
            image[h + 56..h + 72].fill(3);
            image[h + 72..h + 80].copy_from_slice(&entries.to_le_bytes());
            image[h + 80..h + 84].copy_from_slice(&128u32.to_le_bytes());
            image[h + 84..h + 88].copy_from_slice(&128u32.to_le_bytes());
            image[h + 88..h + 92].copy_from_slice(&entries_crc.to_le_bytes());
            let crc = crc32(&image[h..h + 92]);
            image[h + 16..h + 20].copy_from_slice(&crc.to_le_bytes());
        }
        let path = std::env::temp_dir().join(format!("zwin-gpt-{}", std::process::id()));
        fs::write(&path, &image).unwrap();
        toggle_ids(&path).unwrap();
        let changed = fs::read(&path).unwrap();
        for h in [512, 99 * 512] {
            assert_ne!(changed[h + 56..h + 72], image[h + 56..h + 72]);
            let mut header = changed[h..h + 92].to_vec();
            header[16..20].fill(0);
            assert_eq!(crc32(&header).to_le_bytes(), changed[h + 16..h + 20]);
        }
        assert_ne!(changed[2 * 512 + 16], image[2 * 512 + 16]);
        toggle_ids(&path).unwrap();
        assert!(fs::read(&path).unwrap() == image);
        fs::remove_file(path).unwrap();
    }
}
