use super::{wide, win};
use std::{
    ffi::c_void,
    io::{self, Read, Write},
    mem::{size_of, zeroed},
    ptr::{null, null_mut},
};
use windows_sys::{
    Win32::{
        Devices::{Communication::*, DeviceAndDriverInstallation::*},
        Foundation::{
            CloseHandle, ERROR_NO_MORE_ITEMS, GENERIC_READ, GENERIC_WRITE, HANDLE,
            INVALID_HANDLE_VALUE,
        },
        Storage::FileSystem::{
            CreateFileW, FILE_ATTRIBUTE_NORMAL, OPEN_EXISTING, ReadFile, WriteFile,
        },
        System::Registry::{KEY_QUERY_VALUE, RRF_RT_REG_SZ, RegCloseKey, RegGetValueW},
    },
    core::{GUID, w},
};
use zigbee_coordinator::config::Usb;

const COM_PORTS: GUID = GUID::from_u128(0x86e0d1e0_8089_11d0_9ce4_08003e301f73);

struct DeviceSet(HDEVINFO);

impl Drop for DeviceSet {
    fn drop(&mut self) {
        // SAFETY: this set was returned by SetupDiGetClassDevsW.
        unsafe { SetupDiDestroyDeviceInfoList(self.0) };
    }
}

pub fn candidates(usb: Usb) -> io::Result<Vec<String>> {
    // SAFETY: the GUID and all buffers remain valid for each call. Device info
    // is used only with the owning set. Registry keys are closed after use.
    unsafe {
        let handle = SetupDiGetClassDevsW(
            &COM_PORTS,
            null(),
            null_mut(),
            DIGCF_PRESENT | DIGCF_DEVICEINTERFACE,
        );
        if handle == INVALID_HANDLE_VALUE as HDEVINFO {
            return Err(io::Error::last_os_error());
        }
        let set = DeviceSet(handle);
        let needle = format!("VID_{:04X}&PID_{:04X}", usb.vid, usb.pid);
        let mut ports = Vec::new();
        for index in 0.. {
            let mut device: SP_DEVINFO_DATA = zeroed();
            device.cbSize = size_of::<SP_DEVINFO_DATA>() as u32;
            if SetupDiEnumDeviceInfo(set.0, index, &mut device) == 0 {
                let error = io::Error::last_os_error();
                if error.raw_os_error() == Some(ERROR_NO_MORE_ITEMS as i32) {
                    break;
                }
                return Err(error);
            }
            let mut id = [0u16; 512];
            if SetupDiGetDeviceInstanceIdW(
                set.0,
                &device,
                id.as_mut_ptr(),
                id.len() as u32,
                null_mut(),
            ) == 0
            {
                return Err(io::Error::last_os_error());
            }
            if !String::from_utf16_lossy(&id)
                .to_ascii_uppercase()
                .contains(&needle)
            {
                continue;
            }
            let key = SetupDiOpenDevRegKey(
                set.0,
                &device,
                DICS_FLAG_GLOBAL,
                0,
                DIREG_DEV,
                KEY_QUERY_VALUE,
            );
            if key == INVALID_HANDLE_VALUE {
                return Err(io::Error::last_os_error());
            }
            let mut port = [0u16; 32];
            let mut length = size_of_val(&port) as u32;
            let result = RegGetValueW(
                key,
                null(),
                w!("PortName"),
                RRF_RT_REG_SZ,
                null_mut(),
                port.as_mut_ptr().cast::<c_void>(),
                &mut length,
            );
            RegCloseKey(key);
            if result != 0 {
                return Err(io::Error::from_raw_os_error(result as i32));
            }
            let end = port
                .iter()
                .position(|&value| value == 0)
                .unwrap_or(port.len());
            let name = String::from_utf16_lossy(&port[..end]).to_ascii_uppercase();
            if name
                .strip_prefix("COM")
                .is_some_and(|number| number.parse::<u16>().is_ok_and(|port| port > 0))
            {
                ports.push(name);
            }
        }
        ports.sort_unstable();
        ports.dedup();
        Ok(ports)
    }
}

pub struct Serial(HANDLE);

impl Serial {
    pub fn purge(&self) -> io::Result<()> {
        // SAFETY: the port owns this live handle. The worker is its sole user.
        win(unsafe { PurgeComm(self.0, PURGE_RXCLEAR | PURGE_TXCLEAR) })
    }

    pub fn open(port: &str) -> io::Result<Self> {
        let path = wide(&format!(r"\\.\{port}"));
        // SAFETY: the path is NUL terminated, and all structures are
        // initialized before passing their addresses to Win32.
        unsafe {
            let handle = CreateFileW(
                path.as_ptr(),
                GENERIC_READ | GENERIC_WRITE,
                0,
                null(),
                OPEN_EXISTING,
                FILE_ATTRIBUTE_NORMAL,
                null_mut(),
            );
            if handle == INVALID_HANDLE_VALUE {
                return Err(io::Error::last_os_error());
            }
            let port = Self(handle);
            let mut config: DCB = zeroed();
            config.DCBlength = size_of::<DCB>() as u32;
            win(GetCommState(handle, &mut config))?;
            config.BaudRate = 115200;
            config.ByteSize = 8;
            config.Parity = NOPARITY;
            config.StopBits = ONESTOPBIT;
            config._bitfield = 1; // binary mode, DTR/RTS and software flow control disabled
            win(SetCommState(handle, &config))?;
            let timeouts = COMMTIMEOUTS {
                ReadIntervalTimeout: u32::MAX,
                ReadTotalTimeoutMultiplier: u32::MAX,
                ReadTotalTimeoutConstant: 80,
                WriteTotalTimeoutMultiplier: 0,
                WriteTotalTimeoutConstant: 500,
            };
            win(SetCommTimeouts(handle, &timeouts))?;
            win(PurgeComm(handle, PURGE_RXCLEAR | PURGE_TXCLEAR))?;
            Ok(port)
        }
    }
}

impl Read for Serial {
    fn read(&mut self, bytes: &mut [u8]) -> io::Result<usize> {
        let mut count = 0;
        // SAFETY: the byte buffer is writable and both pointers live for this synchronous call.
        win(unsafe {
            ReadFile(
                self.0,
                bytes.as_mut_ptr(),
                bytes.len().min(u32::MAX as usize) as u32,
                &mut count,
                null_mut(),
            )
        })?;
        Ok(count as usize)
    }
}

impl Write for Serial {
    fn write(&mut self, bytes: &[u8]) -> io::Result<usize> {
        let mut count = 0;
        // SAFETY: both pointers live for this synchronous call.
        win(unsafe {
            WriteFile(
                self.0,
                bytes.as_ptr(),
                bytes.len().min(u32::MAX as usize) as u32,
                &mut count,
                null_mut(),
            )
        })?;
        Ok(count as usize)
    }

    fn flush(&mut self) -> io::Result<()> {
        Ok(())
    }
}

impl Drop for Serial {
    fn drop(&mut self) {
        // SAFETY: the serial port exclusively owns this valid handle.
        unsafe { CloseHandle(self.0) };
    }
}
