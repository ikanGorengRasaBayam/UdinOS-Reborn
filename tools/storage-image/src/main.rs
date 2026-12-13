use std::fs::{self, File, OpenOptions};
use std::io::{Read, Seek, SeekFrom, Write};
use std::path::Path;
use std::sync::Mutex;

use udin_storage::gpt::{self, UDINFS_TYPE_GUID};
use udin_storage::udinfs::{check_udinfs, format_udinfs, UdinFs};
use udin_storage::{BlockDevice, BlockError, PartitionSliceDevice};

struct FileBlockDevice {
    file: Mutex<File>,
    sectors: u64,
}

impl FileBlockDevice {
    fn open(path: &Path) -> Result<Self, String> {
        let file = OpenOptions::new()
            .read(true)
            .write(true)
            .open(path)
            .map_err(|error| error.to_string())?;
        let bytes = file.metadata().map_err(|error| error.to_string())?.len();
        if bytes % 512 != 0 {
            return Err("disk image size is not a multiple of 512 bytes".into());
        }
        Ok(Self {
            file: Mutex::new(file),
            sectors: bytes / 512,
        })
    }

    fn read_at(&self, lba: u64, count: usize, output: &mut [u8]) -> Result<(), BlockError> {
        let expected = count.checked_mul(512).ok_or(BlockError::InvalidBuffer)?;
        if expected != output.len()
            || lba
                .checked_add(count as u64)
                .is_none_or(|end| end > self.sectors)
        {
            return Err(BlockError::OutOfBounds);
        }
        let offset = lba.checked_mul(512).ok_or(BlockError::OutOfBounds)?;
        let mut file = self.file.lock().map_err(|_| BlockError::Io)?;
        file.seek(SeekFrom::Start(offset))
            .map_err(|_| BlockError::Io)?;
        file.read_exact(output).map_err(|_| BlockError::Io)
    }

    fn write_at(&self, lba: u64, count: usize, input: &[u8]) -> Result<(), BlockError> {
        let expected = count.checked_mul(512).ok_or(BlockError::InvalidBuffer)?;
        if expected != input.len()
            || lba
                .checked_add(count as u64)
                .is_none_or(|end| end > self.sectors)
        {
            return Err(BlockError::OutOfBounds);
        }
        let offset = lba.checked_mul(512).ok_or(BlockError::OutOfBounds)?;
        let mut file = self.file.lock().map_err(|_| BlockError::Io)?;
        file.seek(SeekFrom::Start(offset))
            .map_err(|_| BlockError::Io)?;
        file.write_all(input).map_err(|_| BlockError::Io)
    }
}

impl BlockDevice for FileBlockDevice {
    fn sector_size(&self) -> u32 {
        512
    }

    fn sector_count(&self) -> u64 {
        self.sectors
    }

    fn read_sectors(&self, lba: u64, count: usize, buf: &mut [u8]) -> Result<(), BlockError> {
        self.read_at(lba, count, buf)
    }

    fn write_sectors(&self, lba: u64, count: usize, buf: &[u8]) -> Result<(), BlockError> {
        self.write_at(lba, count, buf)
    }

    fn flush(&self) -> Result<(), BlockError> {
        self.file
            .lock()
            .map_err(|_| BlockError::Io)?
            .sync_all()
            .map_err(|_| BlockError::Io)
    }
}

fn populate_image(
    image_path: &Path,
    init_path: &Path,
    shell_path: &Path,
    utility_path: &Path,
) -> Result<(), String> {
    let device = FileBlockDevice::open(image_path)?;
    let mut mbr = [0; 512];
    let mut header = [0; 512];
    device
        .read_sectors(0, 1, &mut mbr)
        .and_then(|_| device.read_sectors(1, 1, &mut header))
        .map_err(|error| format!("could not read GPT headers: {error:?}"))?;

    let entry_count = u32::from_le_bytes(header[80..84].try_into().unwrap());
    let entry_size = u32::from_le_bytes(header[84..88].try_into().unwrap());
    let entries_lba = u64::from_le_bytes(header[72..80].try_into().unwrap());
    let entries_length = usize::try_from(entry_count)
        .ok()
        .and_then(|count| count.checked_mul(usize::try_from(entry_size).ok()?))
        .ok_or("GPT entry-array size overflows")?;
    let entries_sectors = entries_length
        .checked_add(511)
        .ok_or("GPT entry-array size overflows")?
        / 512;
    let mut entries = vec![0; entries_sectors * 512];
    device
        .read_sectors(entries_lba, entries_sectors, &mut entries)
        .map_err(|error| format!("could not read GPT entries: {error:?}"))?;
    let table = gpt::validate_gpt(
        &mbr,
        &header,
        &entries[..entries_length],
        device.sector_count(),
    )
    .map_err(|error| format!("invalid GPT: {error:?}"))?;
    let (_, partition) = table
        .find_type(&UDINFS_TYPE_GUID)
        .ok_or("UdinFS GPT partition was not found")?;
    let partition = PartitionSliceDevice::new(device, partition.first_lba, partition.last_lba + 1)
        .map_err(|error| format!("invalid UdinFS partition: {error:?}"))?;

    format_udinfs(&partition, 256, [0x55; 16])
        .map_err(|error| format!("UdinFS format failed: {error:?}"))?;
    let contents = fs::read(init_path).map_err(|error| error.to_string())?;
    let mut filesystem =
        UdinFs::mount(&partition).map_err(|error| format!("UdinFS mount failed: {error:?}"))?;
    filesystem
        .mkdir("/sbin")
        .map_err(|error| format!("could not create /sbin: {error:?}"))?;
    filesystem
        .create_file("/sbin/init")
        .map_err(|error| format!("could not create /sbin/init: {error:?}"))?;
    let written = filesystem
        .write_at("/sbin/init", 0, &contents)
        .map_err(|error| format!("could not write /sbin/init: {error:?}"))?;
    filesystem
        .mkdir("/bin")
        .map_err(|error| format!("could not create /bin: {error:?}"))?;
    install_file(&mut filesystem, "/bin/udsh", shell_path)?;
    for applet in [
        "ls", "cat", "mkdir", "rmdir", "rm", "cp", "mv", "touch", "stat", "grep", "wc", "uptime",
        "uname", "echo", "ip", "ping", "dhcp", "nslookup", "ntpdate", "nc", "sync", "udbox",
    ] {
        install_file(&mut filesystem, &format!("/bin/{applet}"), utility_path)?;
    }
    if written != contents.len() {
        return Err("short write while installing /sbin/init".into());
    }
    filesystem
        .unmount()
        .map_err(|error| format!("UdinFS sync failed: {error:?}"))?;
    check_udinfs(&partition)
        .map_err(|error| format!("formatted UdinFS image failed consistency check: {error:?}"))?;
    Ok(())
}

fn install_file<D: BlockDevice>(
    filesystem: &mut UdinFs<'_, D>,
    path: &str,
    host_path: &Path,
) -> Result<(), String> {
    let contents = fs::read(host_path).map_err(|error| error.to_string())?;
    filesystem
        .create_file(path)
        .map_err(|error| format!("could not create {path}: {error:?}"))?;
    let written = filesystem
        .write_at(path, 0, &contents)
        .map_err(|error| format!("could not write {path}: {error:?}"))?;
    if written != contents.len() {
        return Err(format!("short write while installing {path}"));
    }
    Ok(())
}

fn main() {
    let mut args = std::env::args_os().skip(1);
    let image = args
        .next()
        .expect("usage: udin-storage-image IMAGE INIT_ELF");
    let init = args
        .next()
        .expect("usage: udin-storage-image IMAGE INIT_ELF UDSH_ELF UDBOX_ELF");
    let shell = args
        .next()
        .expect("usage: udin-storage-image IMAGE INIT_ELF UDSH_ELF UDBOX_ELF");
    let utility = args
        .next()
        .expect("usage: udin-storage-image IMAGE INIT_ELF UDSH_ELF UDBOX_ELF");
    if args.next().is_some() {
        eprintln!("usage: udin-storage-image IMAGE INIT_ELF UDSH_ELF UDBOX_ELF");
        std::process::exit(2);
    }
    if let Err(error) = populate_image(
        Path::new(&image),
        Path::new(&init),
        Path::new(&shell),
        Path::new(&utility),
    ) {
        eprintln!("storage image preparation failed: {error}");
        std::process::exit(1);
    }
}
