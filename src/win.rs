//! The Windows API calls the standard library does not offer.

use std::fs::{File, OpenOptions};
use std::io::{self, Error};
use std::mem::{size_of, zeroed};
use std::os::windows::io::AsRawHandle;
use std::process::Child;
use std::ptr::{null, null_mut};

use windows_sys::Win32::Foundation::{CloseHandle, HANDLE, INVALID_HANDLE_VALUE, WAIT_OBJECT_0};
use windows_sys::Win32::System::Console::{SetConsoleCP, SetConsoleOutputCP};
use windows_sys::Win32::System::Diagnostics::ToolHelp::{
    CreateToolhelp32Snapshot, Process32FirstW, Process32NextW, PROCESSENTRY32W, TH32CS_SNAPPROCESS,
};
use windows_sys::Win32::System::Ioctl::{
    DISK_GEOMETRY, DISK_GROW_PARTITION, FSCTL_EXTEND_VOLUME, GET_LENGTH_INFORMATION, IOCTL_DISK_GET_LENGTH_INFO,
    IOCTL_DISK_GET_PARTITION_INFO_EX, IOCTL_DISK_GROW_PARTITION, IOCTL_DISK_UPDATE_DRIVE_SIZE,
    IOCTL_STORAGE_GET_DEVICE_NUMBER, PARTITION_INFORMATION_EX, STORAGE_DEVICE_NUMBER,
};
use windows_sys::Win32::System::JobObjects::{AssignProcessToJobObject, CreateJobObjectW, TerminateJobObject};
use windows_sys::Win32::System::Threading::{
    OpenProcess, TerminateProcess, WaitForSingleObject, PROCESS_SYNCHRONIZE, PROCESS_TERMINATE,
};
use windows_sys::Win32::System::IO::DeviceIoControl;

fn check(ok: i32) -> io::Result<()> {
    if ok == 0 {
        Err(Error::last_os_error())
    } else {
        Ok(())
    }
}

/// A handle that is closed when it goes out of scope.
struct Handle(HANDLE);

// SAFETY: kernel handles may be used from any thread.
unsafe impl Send for Handle {}
unsafe impl Sync for Handle {}

impl Drop for Handle {
    fn drop(&mut self) {
        // SAFETY: the handle is open and owned by this value.
        unsafe { CloseHandle(self.0) };
    }
}

/// Programs write text in the code page of the console, and the other side expects UTF-8.
pub fn use_utf8() {
    const UTF8: u32 = 65001;
    // SAFETY: plain calls; without a console they fail, and there is nothing to set.
    unsafe {
        SetConsoleCP(UTF8);
        SetConsoleOutputCP(UTF8);
    }
}

/// Holds a program and everything it starts. Dropping it does not end them.
pub struct Job(Handle);

impl Job {
    pub fn new() -> io::Result<Self> {
        // SAFETY: both arguments may be null.
        let handle = unsafe { CreateJobObjectW(null(), null()) };
        if handle.is_null() {
            Err(Error::last_os_error())
        } else {
            Ok(Self(Handle(handle)))
        }
    }

    /// Fails only when the program has ended already, and then there is nothing to hold.
    pub fn assign(&self, child: &Child) {
        // SAFETY: both handles are open.
        unsafe { AssignProcessToJobObject(self.0 .0, child.as_raw_handle()) };
    }

    pub fn terminate(&self) {
        // SAFETY: the handle is open.
        unsafe { TerminateJobObject(self.0 .0, 1) };
    }
}

/// Whether the program ended within this time.
pub fn wait(child: &Child, ms: u32) -> bool {
    // SAFETY: the handle is open as long as the child is.
    unsafe { WaitForSingleObject(child.as_raw_handle(), ms) == WAIT_OBJECT_0 }
}

pub struct Process {
    pub pid: u32,
    pub parent: u32,
    pub name: String,
}

pub fn processes() -> io::Result<Vec<Process>> {
    // SAFETY: the snapshot handle is checked, and the entry has its size set as the calls require.
    unsafe {
        let snapshot = CreateToolhelp32Snapshot(TH32CS_SNAPPROCESS, 0);
        if snapshot == INVALID_HANDLE_VALUE {
            return Err(Error::last_os_error());
        }
        let snapshot = Handle(snapshot);
        let mut entry: PROCESSENTRY32W = zeroed();
        entry.dwSize = size_of::<PROCESSENTRY32W>() as u32;
        let mut all = Vec::new();
        let mut more = Process32FirstW(snapshot.0, &mut entry);
        while more != 0 {
            let len = entry.szExeFile.iter().position(|&c| c == 0).unwrap_or(entry.szExeFile.len());
            all.push(Process {
                pid: entry.th32ProcessID,
                parent: entry.th32ParentProcessID,
                name: String::from_utf16_lossy(&entry.szExeFile[..len]),
            });
            more = Process32NextW(snapshot.0, &mut entry);
        }
        Ok(all)
    }
}

/// Ends a process and waits until it is gone; the system only begins with it at once.
pub fn terminate(pid: u32) -> io::Result<()> {
    // SAFETY: the handle is checked before it is used and closed by `Handle`.
    unsafe {
        let handle = OpenProcess(PROCESS_TERMINATE | PROCESS_SYNCHRONIZE, 0, pid);
        if handle.is_null() {
            return Err(Error::last_os_error());
        }
        let handle = Handle(handle);
        check(TerminateProcess(handle.0, 1))?;
        WaitForSingleObject(handle.0, 5000);
    }
    Ok(())
}

/// DeviceIoControl with plain structures. `In` and `Out` must be the ones the code is defined with.
unsafe fn control<In, Out>(device: &File, code: u32, input: Option<&In>, output: Option<&mut Out>) -> io::Result<()> {
    let (input, input_len) = input.map_or((null(), 0), |i| (i as *const In, size_of::<In>() as u32));
    let (output, output_len) = output.map_or((null_mut(), 0), |o| (o as *mut Out, size_of::<Out>() as u32));
    let mut returned = 0;
    check(DeviceIoControl(
        device.as_raw_handle(),
        code,
        input.cast(),
        input_len,
        output.cast(),
        output_len,
        &mut returned,
        null_mut(),
    ))
}

/// Lets C: use all of its disk, after the disk has become larger.
pub fn grow_system_disk() -> io::Result<String> {
    const MIB: i64 = 1 << 20;
    let open = |path: &str| {
        OpenOptions::new().read(true).write(true).open(path).map_err(|e| Error::new(e.kind(), format!("{path}: {e}")))
    };
    let volume = open(r"\\.\C:")?;
    // SAFETY: every code is used with the structures its documentation names; all of them are plain data.
    unsafe {
        let mut number: STORAGE_DEVICE_NUMBER = zeroed();
        control(&volume, IOCTL_STORAGE_GET_DEVICE_NUMBER, None::<&()>, Some(&mut number))?;
        let disk = open(&format!(r"\\.\PhysicalDrive{}", number.DeviceNumber))?;
        let mut geometry: DISK_GEOMETRY = zeroed();
        control(&disk, IOCTL_DISK_UPDATE_DRIVE_SIZE, None::<&()>, Some(&mut geometry))?;
        let mut length: GET_LENGTH_INFORMATION = zeroed();
        control(&disk, IOCTL_DISK_GET_LENGTH_INFO, None::<&()>, Some(&mut length))?;
        let mut partition: PARTITION_INFORMATION_EX = zeroed();
        control(&volume, IOCTL_DISK_GET_PARTITION_INFO_EX, None::<&()>, Some(&mut partition))?;

        // The last MiB stays free for the second copy of the partition table.
        let end = (length.Length / MIB - 1) * MIB;
        let more = end - partition.StartingOffset - partition.PartitionLength;
        let mut size = partition.PartitionLength;
        if more >= MIB {
            let grow = DISK_GROW_PARTITION { PartitionNumber: partition.PartitionNumber, BytesToGrow: more };
            control(&disk, IOCTL_DISK_GROW_PARTITION, Some(&grow), None::<&mut ()>)?;
            size += more;
        }
        let sectors = size / i64::from(geometry.BytesPerSector.max(512));
        control(&volume, FSCTL_EXTEND_VOLUME, Some(&sectors), None::<&mut ()>)?;
        Ok(format!("C: has {} GB", size / MIB / 1024))
    }
}
