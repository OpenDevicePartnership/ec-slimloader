#[repr(C)]
#[derive(Copy, Clone)]
pub struct VectorAndHeaderRaw {
    // ARM CortexM vector table interleaved with NXP bootloader fields
    pub initial_sp: u32,             // 0x00 Stack pointer
    pub reset: u32,                  // 0x04 Reset handler
    pub nmi: u32,                    // 0x08 NMI
    pub hard_fault: u32,             // 0x0C HardFault
    pub mem_manage: u32,             // 0x10 MemManageFault
    pub bus_fault: u32,              // 0x14 BusFault
    pub usage_fault: u32,            // 0x18 UsageFault
    pub secure_fault: u32,           // 0x1C SecureFault
    pub image_length: u32,           // 0x20 Image length (total length - including signature)
    pub image_type: u32,             // 0x24 Image type: 0x0=plain XIP, 0x4=signed XIP, 0x5=CRC XIP
    pub extended_header_offset: u32, // 0x28 Offset to extended header (AHAB container)
    pub svc: u32,                    // 0x2C SVCall
    pub debug_mon: u32,              // 0x30 DebugMonitor
    pub load_address: u32,           // 0x34 Load address (image link address)
    pub pendsv: u32,                 // 0x38 PendSV
    pub systick: u32,                // 0x3C SysTick
}

impl VectorAndHeaderRaw {
    pub const SIZE: usize = core::mem::size_of::<Self>(); // 0x40 bytes (16 x u32)

    /// Decode the raw header from its first [`Self::SIZE`] bytes, little-endian:
    /// the AHAB byte order, and the order the Cortex-M33 reads.
    fn from_bytes(bytes: &[u8]) -> Self {
        let word = |offset: usize| {
            u32::from_le_bytes([bytes[offset], bytes[offset + 1], bytes[offset + 2], bytes[offset + 3]])
        };
        Self {
            initial_sp: word(0x00),
            reset: word(0x04),
            nmi: word(0x08),
            hard_fault: word(0x0C),
            mem_manage: word(0x10),
            bus_fault: word(0x14),
            usage_fault: word(0x18),
            secure_fault: word(0x1C),
            image_length: word(0x20),
            image_type: word(0x24),
            extended_header_offset: word(0x28),
            svc: word(0x2C),
            debug_mon: word(0x30),
            load_address: word(0x34),
            pendsv: word(0x38),
            systick: word(0x3C),
        }
    }
}

pub struct ImageHeader {
    pub raw: VectorAndHeaderRaw,
}

impl ImageHeader {
    /// Read and validate an image header within its backing slice.
    pub fn from_slice(image: &[u8]) -> Result<Self, HeaderError> {
        let Some(header_bytes) = image.get(..VectorAndHeaderRaw::SIZE) else {
            return Err(HeaderError::LengthTooSmall);
        };
        // The header doubles as the vector table, which the hardware requires
        // to be word-aligned; a misaligned base means the caller sliced wrong.
        if !(image.as_ptr() as usize).is_multiple_of(core::mem::align_of::<VectorAndHeaderRaw>()) {
            return Err(HeaderError::Alignment);
        }
        let slot_size = u32::try_from(image.len()).map_err(|_| HeaderError::LengthTooLarge)?;
        let raw = VectorAndHeaderRaw::from_bytes(header_bytes);
        if raw.image_length == 0 {
            return Err(HeaderError::LengthZero);
        }
        if raw.image_length < VectorAndHeaderRaw::SIZE as u32 {
            return Err(HeaderError::LengthTooSmall);
        }
        if raw.image_length > slot_size {
            return Err(HeaderError::LengthTooLarge);
        }
        if raw.extended_header_offset >= raw.image_length {
            return Err(HeaderError::CertOffset);
        }
        // Enforce signed XIP image type (0x04) for cold boot (lower 6 bits == 0x04)
        let img_type_low = raw.image_type & 0x3F;
        if img_type_low != 0x04 {
            return Err(HeaderError::Type);
        }
        Ok(Self { raw })
    }

    pub fn image_length(&self) -> u32 {
        self.raw.image_length
    }
    pub fn cert_block_offset(&self) -> u32 {
        self.raw.extended_header_offset
    }
    pub fn load_address(&self) -> u32 {
        self.raw.load_address
    }
    pub fn container_header_offset(&self) -> u32 {
        self.raw.extended_header_offset
    }
    pub fn extended_header_offset(&self) -> u32 {
        self.raw.extended_header_offset
    }
    pub fn certificate_offset(&self) -> u32 {
        self.cert_block_offset()
    }
    pub fn manifest_offset(&self) -> u32 {
        // assume manifest immediately after certificate block
        self.cert_block_offset() // caller will add certificate size once parsed
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
#[cfg_attr(feature = "defmt", derive(defmt::Format))]
pub enum HeaderError {
    LengthZero,
    LengthTooSmall,
    LengthTooLarge,
    CertOffset,
    Alignment,
    Type,
}

#[cfg(test)]
mod tests {
    use super::*;

    #[repr(align(4))]
    struct AlignedImage([u8; 68]);

    fn signed_image() -> AlignedImage {
        let mut image = AlignedImage([0; 68]);
        image.0[0x20..0x24].copy_from_slice(&64u32.to_le_bytes());
        image.0[0x24..0x28].copy_from_slice(&4u32.to_le_bytes());
        image.0[0x28..0x2c].copy_from_slice(&0x30u32.to_le_bytes());
        image
    }

    #[test]
    fn slice_rejects_truncated_headers() {
        let image = signed_image();
        for len in 0..64 {
            assert!(matches!(
                ImageHeader::from_slice(&image.0[..len]),
                Err(HeaderError::LengthTooSmall)
            ));
        }
    }

    #[test]
    fn slice_rejects_image_length_beyond_backing_storage() {
        let mut image = signed_image();
        image.0[0x20..0x24].copy_from_slice(&65u32.to_le_bytes());
        assert!(matches!(
            ImageHeader::from_slice(&image.0[..64]),
            Err(HeaderError::LengthTooLarge)
        ));
    }

    #[test]
    fn slice_rejects_image_length_smaller_than_header() {
        let mut image = signed_image();
        image.0[0x20..0x24].copy_from_slice(&63u32.to_le_bytes());
        assert!(matches!(
            ImageHeader::from_slice(&image.0[..64]),
            Err(HeaderError::LengthTooSmall)
        ));
    }

    #[test]
    fn slice_accepts_image_fitting_backing_storage() {
        let image = signed_image();
        let header = ImageHeader::from_slice(&image.0[..64]).unwrap();
        assert_eq!(header.image_length(), 64);
        assert_eq!(header.extended_header_offset(), 0x30);
    }

    #[test]
    fn slice_rejects_unaligned_header() {
        let image = signed_image();
        assert!(matches!(
            ImageHeader::from_slice(&image.0[1..65]),
            Err(HeaderError::Alignment)
        ));
    }
}
