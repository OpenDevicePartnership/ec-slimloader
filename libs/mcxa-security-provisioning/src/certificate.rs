// AHAB container + certificate parsing for MCXA family with PQC support.
// Supports hybrid keys: ECDSA P-384 and ML-DSA-87.
use core::mem::size_of;

use embassy_mcxa::{peripherals, Peri};

// 384-bit Root Key Table Hash (SHA-384 digest of RoTK public key X||Y)
#[derive(Copy, Clone, Debug, PartialEq, Eq)]
#[repr(C, align(4))]
pub struct Rkth([u8; 48]);

impl Rkth {
    pub fn as_words(self) -> [u32; 12] {
        // Native byte order
        let mut words = [0u32; 12];
        let (chunks, _) = self.0.as_chunks::<4>();
        for (word, bytes) in words.iter_mut().zip(chunks) {
            *word = u32::from_ne_bytes(*bytes);
        }
        words
    }

    pub fn as_bytes(&self) -> &[u8] {
        &self.0
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum CertError {
    Bounds,
    Align,
    Tag,
    Version,
}

// ===== AHAB structures (per MCXN556S RM tables) =====

/// Minimal parsed view to feed ROM authentication. All slices borrow from the parsed image.
pub struct AhabParsed<'a> {
    pub container: AhabContainerHeaderRaw,
    /// `images_count` image entries in their raw [`AhabImageEntryRaw`] layout.
    pub images: &'a [u8],
    pub images_count: usize,
    pub sigblk: AhabSignatureBlockRaw,
    pub srk_array: &'a [u8],
    /// `None` in SRK-only mode.
    pub cert: Option<&'a [u8]>,
    pub sig: &'a [u8],
}

/// Deeper parser structures
pub struct ParsedSrkTable<'a> {
    pub hdr: AhabSrkTableHeaderRaw,
    pub raw_table_bytes: &'a [u8], // Complete 308-byte SRK table for RKTH calculation
}

pub struct ParsedSrkArray<'a> {
    pub hdr: AhabSrkArrayHeaderRaw,
    pub ecdsa_table: ParsedSrkTable<'a>, // ECDSA table (up to 4 ECDSA SRK records)
    pub mldsa_table: ParsedSrkTable<'a>, // ML-DSA table (up to 4 ML-DSA SRK records)
}

fn sha512_rkth_48(peri: Peri<'_, peripherals::SGI0>, input: &[u8]) -> Option<[u8; 48]> {
    let mut blocking_hasher = embassy_mcxa::sgi::Sgi::new_blocking(peri).ok()?.hasher();

    blocking_hasher.hsm_sha512_rkth(input)
}

#[repr(C)]
#[derive(Clone, Copy)]
pub struct AhabContainerHeaderRaw {
    // Word 0: Tag (31-24), Length (23-8), Version (7-0)
    pub word0: u32, // Tag(31-24) | Length(23-8) | Version(7-0)
    // Word 1: Flags
    pub flags: u32, // SRK set (3-0), SRK selection (5-4), reserved (31-6)
    // Word 2: # of images (31-24), Fuse version (23-16), SW version (15-0)
    pub word2: u32, // Images(31-24) | Fuse ver(23-16) | SW ver(15-0)
    // Word 3: Reserved (31-24), Cert version (23-16), Signature block offset (15-0)
    pub word3: u32, // Reserved(31-24) | Cert ver(23-16) | Sigblk offset(15-0)
}

impl AhabContainerHeaderRaw {
    fn from_bytes(bytes: &[u8]) -> Result<Self, CertError> {
        Ok(Self {
            word0: read_u32(bytes, 0)?,
            flags: read_u32(bytes, 4)?,
            word2: read_u32(bytes, 8)?,
            word3: read_u32(bytes, 12)?,
        })
    }

    /// Get tag from word0 (bits 31-24)
    pub fn tag(&self) -> u8 {
        (self.word0 >> 24) as u8
    }

    /// Get the total container length from word0 (bits 23-8)
    pub fn length(&self) -> u16 {
        ((self.word0 >> 8) & 0xFFFF) as u16
    }

    /// Get version from word0 (bits 7-0)
    pub fn version(&self) -> u8 {
        (self.word0 & 0xFF) as u8
    }

    /// Get image count from word2 (bits 31-24)
    pub fn image_count(&self) -> u8 {
        (self.word2 >> 24) as u8
    }

    /// Get fuse version from word2 (bits 23-16)
    pub fn fuse_version(&self) -> u8 {
        ((self.word2 >> 16) & 0xFF) as u8
    }

    /// Get software version from word2 (bits 15-0)
    pub fn sw_version(&self) -> u16 {
        (self.word2 & 0xFFFF) as u16
    }

    /// Get certificate version from word3 (bits 23-16)
    pub fn cert_version(&self) -> u8 {
        ((self.word3 >> 16) & 0xFF) as u8
    }

    /// Get the signature block offset from word3 (bits 15-0)
    pub fn signature_block_offset(&self) -> u32 {
        self.word3 & 0xFFFF
    }

    /// Get SRK set from flags (bits 3-0)
    pub fn srk_set(&self) -> u8 {
        (self.flags & 0xF) as u8
    }

    /// Get SRK selection from flags (bits 5-4)
    pub fn srk_selection(&self) -> u8 {
        ((self.flags >> 4) & 0x3) as u8
    }

    /// Compute combined version for anti-rollback check
    pub fn combined_version(&self) -> u16 {
        (self.sw_version() << 8) | (self.fuse_version() as u16)
    }
}

#[repr(C)]
pub struct AhabImageEntryRaw {
    // Word 0: Image offset (32 bits)
    pub offset: u32, // Offset in bytes from start of container header to beginning of image
    // Word 1: Image size (32 bits)
    pub size: u32, // Size of the image in bytes
    // Words 2-3: Load address (64 bits - high word set to zero on MCXN556S)
    pub load_address: u64, // Address where image is copied to in memory by ROM
    // Words 4-5: Entry point (64 bits - high word set to zero on MCXN556S)
    pub entry_point: u64, // Entry point of the image (absolute address)
    // Word 6: Flags (32 bits)
    pub flags: u32, // Image type (3-0), Core ID (7-4), Hash type (11-8), Reserved (31-12)
    // Word 7: Reserved (32 bits)
    pub reserved1: u32, // Reserved
    // Words 8-23: Hash (512 bits = 64 bytes, left-aligned and zero-padded)
    pub hash: [u8; 64], // Hash of image (SHA2_384 or SHA2_512)
    // Words 24-31: Reserved (256 bits = 32 bytes, set to 0)
    pub reserved2: [u8; 32], // Unused, set to 256'b0
}

impl AhabImageEntryRaw {
    /// Get image type from flags (bits 3-0)
    pub fn image_type(&self) -> u8 {
        (self.flags & 0xF) as u8
    }

    /// Check if this is an SB4 file
    pub fn is_sb4_file(&self) -> bool {
        self.image_type() == 0xF
    }

    /// Get core ID from flags (bits 7-4) - Reserved on MCXN556S
    pub fn core_id(&self) -> u8 {
        ((self.flags >> 4) & 0xF) as u8
    }

    /// Get hash type from flags (bits 11-8)
    pub fn hash_type(&self) -> u8 {
        ((self.flags >> 8) & 0xF) as u8
    }

    /// Check if hash type is SHA2_384
    pub fn is_sha384(&self) -> bool {
        self.hash_type() == 0x1
    }

    /// Check if hash type is SHA2_512
    pub fn is_sha512(&self) -> bool {
        self.hash_type() == 0x2
    }
}

#[repr(C)]
#[derive(Clone, Copy)]
pub struct AhabSignatureBlockRaw {
    // Word 0: Tag (31-24), Length (23-8), Version (7-0)
    pub word0: u32, // Tag(31-24) | Length(23-8) | Version(7-0)
    // Word 1: SRK table array offset (31-16), Certificate offset (15-0)
    pub word1: u32, // SRK offset(31-16) | Cert offset(15-0)
    // Word 2: Reserved (31-16), Signature offset (15-0)
    pub word2: u32, // Reserved(31-16) | Signature offset(15-0)
    // Word 3: Reserved (48 bits total, continued from Word 2)
    pub reserved2: u32, // bits 31-0: Reserved (completion of 48-bit reserved field)
}

impl AhabSignatureBlockRaw {
    fn from_bytes(bytes: &[u8]) -> Result<Self, CertError> {
        Ok(Self {
            word0: read_u32(bytes, 0)?,
            word1: read_u32(bytes, 4)?,
            word2: read_u32(bytes, 8)?,
            reserved2: read_u32(bytes, 12)?,
        })
    }

    /// Get tag from word0 (bits 31-24)
    pub fn tag(&self) -> u8 {
        (self.word0 >> 24) as u8
    }

    /// Get length from word0 (bits 23-8)
    pub fn length(&self) -> u16 {
        ((self.word0 >> 8) & 0xFFFF) as u16
    }

    /// Get version from word0 (bits 7-0)
    pub fn version(&self) -> u8 {
        (self.word0 & 0xFF) as u8
    }

    /// Get SRK array offset from word1 (bits 31-16)
    pub fn srk_array_offset(&self) -> u16 {
        (self.word1 >> 16) as u16
    }

    /// Get certificate offset from word1 (bits 15-0)
    pub fn cert_offset(&self) -> u16 {
        (self.word1 & 0xFFFF) as u16
    }

    /// Get signature offset from word2 (bits 15-0)
    pub fn signature_offset(&self) -> u16 {
        (self.word2 & 0xFFFF) as u16
    }

    /// Get SRK array offset as u32 for compatibility
    pub fn srk_array_offset_u32(&self) -> u32 {
        self.srk_array_offset() as u32
    }

    /// Get certificate offset as u32 for compatibility  
    pub fn cert_offset_u32(&self) -> u32 {
        self.cert_offset() as u32
    }

    /// Get signature offset as u32 for compatibility
    pub fn signature_offset_u32(&self) -> u32 {
        self.signature_offset() as u32
    }

    /// Check if SRK table array is present (offset != 0x0000)
    pub fn has_srk_table(&self) -> bool {
        self.srk_array_offset() != 0x0000
    }

    /// Check if certificate is present (offset != 0x0000)
    /// If false, only SRK is used for signature verification
    pub fn has_certificate(&self) -> bool {
        self.cert_offset() != 0x0000
    }
}

// Note: Component ordering in signature block:
// 1. SRK table array (Required, starts on 64 bit boundary)
// 2. Certificate (optional, starts on 64 bit boundary)
// 3. Signature (required, starts on 64 bit boundary)
// Container signature covers all data from container header start to signature start.
// All padding must be zeros to maintain 64 bit alignment.

// Note: In hybrid mode, SRK selection targets both ECDSA and ML-DSA keys.
// For example, when selecting SRK0, both first SRKs of first and second
// SRK table will be used. No SRK index mix/match is supported.
//
// SRK table array structure:
//  Single mode: 1 SRK table (ECDSA only)
//    SRK table 0: Non-quantum resistant key (ECDSA)
//  Hybrid mode: 2 SRK tables (ECDSA + ML-DSA)
//    SRK table 0: Non-quantum resistant key (ECDSA)
//    SRK table 1: Quantum-resistant key (ML-DSA)
// Keys must match signing key in algorithm and key length.

#[repr(C)]
#[derive(Clone, Copy)]
pub struct AhabSrkArrayHeaderRaw {
    // Word 0: Tag (31-24), Length (23-8), Version (7-0)
    pub word0: u32, // Tag(31-24) | Length(23-8) | Version(7-0)
    // Word 1: Reserved (31-8), # of SRK Tables (7-0)
    pub word1: u32, // Reserved(31-8) | SRK table count(7-0)
                    // Sequential layout after header:
                    // ECDSA table (SRK table 0) - starts immediately after header
                    // ML-DSA table (SRK table 1) - starts immediately after ECDSA data which is after ECDSA table
                    // SRK data sections follow after respective tables
}

impl AhabSrkArrayHeaderRaw {
    fn from_bytes(bytes: &[u8]) -> Result<Self, CertError> {
        Ok(Self {
            word0: read_u32(bytes, 0)?,
            word1: read_u32(bytes, 4)?,
        })
    }

    /// Get tag from word0 (bits 31-24)
    pub fn tag(&self) -> u8 {
        (self.word0 >> 24) as u8
    }

    /// Get length from word0 (bits 23-8)
    pub fn length(&self) -> u16 {
        ((self.word0 >> 8) & 0xFFFF) as u16
    }

    /// Get version from word0 (bits 7-0)
    pub fn version(&self) -> u8 {
        (self.word0 & 0xFF) as u8
    }

    /// Get SRK table count from word1 (bits 7-0)
    pub fn srk_table_count(&self) -> u8 {
        (self.word1 & 0xFF) as u8
    }

    /// Check if this is hybrid mode (2 SRK tables: ECDSA + ML-DSA)
    pub fn is_hybrid_mode(&self) -> bool {
        self.srk_table_count() == 2
    }

    /// Check if this is single signature mode (1 SRK table: ECDSA only)
    pub fn is_single_mode(&self) -> bool {
        self.srk_table_count() == 1
    }

    /// Get number of signature algorithms supported
    pub fn signature_count(&self) -> u8 {
        self.srk_table_count()
    }
}

#[repr(C)]
pub struct AhabSrkTableHeaderRaw {
    // Word 0: Version (31-24), Length (23-8), Tag (7-0)
    pub word0: u32, // Version(31-24) | Length(23-8) | Tag(7-0)
                    // Words 1-4: SRK records 0-3 (each record is 32 bits)
                    // Followed by actual SRK record structures
}

impl AhabSrkTableHeaderRaw {
    fn from_bytes(bytes: &[u8]) -> Result<Self, CertError> {
        Ok(Self {
            word0: read_u32(bytes, 0)?,
        })
    }

    /// Get version from word0 (bits 31-24)
    pub fn version(&self) -> u8 {
        (self.word0 >> 24) as u8
    }

    /// Get length from word0 (bits 23-8)
    pub fn length(&self) -> u16 {
        ((self.word0 >> 8) & 0xFFFF) as u16
    }

    /// Get tag from word0 (bits 7-0)
    pub fn tag(&self) -> u8 {
        (self.word0 & 0xFF) as u8
    }

    /// Get the size of SRK table excluding SRK data
    pub fn table_size(&self) -> u16 {
        self.length()
    }

    /// Calculate number of SRK records in this table
    /// Each SRK record is a fixed size structure
    pub fn record_count(&self) -> usize {
        // After header (4 bytes), remaining bytes are SRK records
        let record_area_size = self.length().saturating_sub(4) as usize;
        record_area_size / core::mem::size_of::<AhabSrkRecordRaw>()
    }
}

#[repr(C)]
pub struct AhabSrkRecordRaw {
    // Word 0: Sign alg (31-24), Length (23-8), Tag (7-0)
    pub word0: u32, // Sign alg(31-24) | Length(23-8) | Tag(7-0)
    // Word 1: SRK flags (31-24), Reserved (23-16), Key size (15-8), Hash alg (7-0)
    pub word1: u32, // SRK flags(31-24) | Reserved(23-16) | Key size(15-8) | Hash alg(7-0)
    // Word 2: Parameter lengths (format type dependent)
    pub param_lens: u32, // ECDSA: X size (15-0), Y size (31-16) | ML-DSA: Raw key size (15-0)
    // Word 3+: Hash of public key (SRK data) - 512 bits = 16 words
    pub srk_data_hash: [u8; 64], // Hash of SRK Data, 512-bit, left-aligned and zero-padded
}

impl AhabSrkRecordRaw {
    /// Get sign algorithm from word0 (bits 31-24)
    pub fn sign_alg(&self) -> u8 {
        (self.word0 >> 24) as u8
    }

    /// Get length from word0 (bits 23-8)
    pub fn length(&self) -> u16 {
        ((self.word0 >> 8) & 0xFFFF) as u16
    }

    /// Get tag from word0 (bits 7-0)
    pub fn tag(&self) -> u8 {
        (self.word0 & 0xFF) as u8
    }

    /// Get SRK flags from word1 (bits 31-24)
    pub fn srk_flags(&self) -> u8 {
        (self.word1 >> 24) as u8
    }

    /// Get reserved field from word1 (bits 23-16)
    pub fn reserved(&self) -> u8 {
        ((self.word1 >> 16) & 0xFF) as u8
    }

    /// Get key size from word1 (bits 15-8)
    pub fn key_size(&self) -> u8 {
        ((self.word1 >> 8) & 0xFF) as u8
    }

    /// Get hash algorithm from word1 (bits 7-0)
    pub fn hash_alg(&self) -> u8 {
        (self.word1 & 0xFF) as u8
    }

    // Check if this is an ECDSA key
    pub fn is_ecdsa(&self) -> bool {
        self.sign_alg() == 0x27
    }

    // Check if this is an ML-DSA key
    pub fn is_mldsa(&self) -> bool {
        self.sign_alg() == 0xD2
    }

    // Check if this is a SEC384R1 key
    pub fn is_sec384r1(&self) -> bool {
        self.key_size() == 0x2
    }

    // Check if this is an MLDSA87 key
    pub fn is_mldsa87(&self) -> bool {
        self.key_size() == 0xA
    }

    // Check if CA flags are set
    pub fn is_ca(&self) -> bool {
        self.srk_flags() & 0x80 != 0
    }

    // Check if hash algorithm is SHA2_384
    pub fn is_sha384(&self) -> bool {
        self.hash_alg() == 0x1
    }

    // Check if hash algorithm is SHA2_512
    pub fn is_sha512(&self) -> bool {
        self.hash_alg() == 0x2
    }

    // Get X parameter size for ECDSA keys (bits 15-0)
    pub fn ecdsa_x_size(&self) -> u16 {
        (self.param_lens & 0xFFFF) as u16
    }

    // Get Y parameter size for ECDSA keys (bits 31-16)
    pub fn ecdsa_y_size(&self) -> u16 {
        (self.param_lens >> 16) as u16
    }

    // Get raw key size for ML-DSA keys (bits 15-0)
    pub fn mldsa_key_size(&self) -> u16 {
        (self.param_lens & 0xFFFF) as u16
    }
}

#[repr(C)]
pub struct AhabSrkDataHeaderRaw {
    // Word 0: Tag (31-24), Length (23-8), Version (7-0)
    pub word0: u32, // Tag(31-24) | Length(23-8) | Version(7-0)
    // Word 1: Reserved (31-8), SRK record # (7-0)
    pub word1: u32, // Reserved(31-8) | SRK record index(7-0)
                    // Word 2+: Key data (format is type dependent)
                    // ECDSA: X (big endian), Y (big endian) - parameter size aligned, padded with leading zeros
                    // ML-DSA: Raw key (big endian) - parameter size aligned, padded with leading zeros
}

impl AhabSrkDataHeaderRaw {
    fn from_bytes(bytes: &[u8]) -> Result<Self, CertError> {
        Ok(Self {
            word0: read_u32(bytes, 0)?,
            word1: read_u32(bytes, 4)?,
        })
    }

    /// Get tag from word0 (bits 31-24)
    pub fn tag(&self) -> u8 {
        (self.word0 >> 24) as u8
    }

    /// Get length from word0 (bits 23-8)
    pub fn length(&self) -> u16 {
        ((self.word0 >> 8) & 0xFFFF) as u16
    }

    /// Get version from word0 (bits 7-0)
    pub fn version(&self) -> u8 {
        (self.word0 & 0xFF) as u8
    }

    /// Get record index from word1 (bits 7-0)
    pub fn record_index(&self) -> u8 {
        (self.word1 & 0xFF) as u8
    }

    /// Get the total size of SRK data including header
    pub fn total_size(&self) -> u16 {
        self.length()
    }

    /// Get the size of key data (excluding 8-byte header)
    pub fn key_data_size(&self) -> u16 {
        self.length().saturating_sub(8)
    }

    /// Get the SRK record number this data is associated with
    pub fn srk_record_number(&self) -> u8 {
        self.record_index()
    }

    /// Check if this SRK data is for ECDSA (expects 96 bytes: 48 X + 48 Y)
    pub fn is_ecdsa_size(&self) -> bool {
        self.key_data_size() == 96
    }

    /// Check if this SRK data is for ML-DSA-87 (expects 2592 bytes)
    pub fn is_mldsa87_size(&self) -> bool {
        self.key_data_size() == 2592
    }
}

#[repr(C)]
#[derive(Clone, Copy)]
pub struct AhabSignatureHeaderRaw {
    // Word 0: Tag (31-24), Length (23-8), Version (7-0)
    pub word0: u32, // Tag(31-24) | Length(23-8) | Version(7-0)
    // Word 1: Reserved
    pub reserved: u32, // Reserved
                       // Word 2+: Signature data (format is type dependent)
                       // ECDSA: r and s components (curve size aligned, padded with zeros)
                       // ML-DSA: Raw signature
                       // Signatures are in the same order as associated SRK tables
}

impl AhabSignatureHeaderRaw {
    fn from_bytes(bytes: &[u8]) -> Result<Self, CertError> {
        Ok(Self {
            word0: read_u32(bytes, 0)?,
            reserved: read_u32(bytes, 4)?,
        })
    }

    /// Get tag from word0 (bits 31-24)
    pub fn tag(&self) -> u8 {
        (self.word0 >> 24) as u8
    }

    /// Get length from word0 (bits 23-8)
    pub fn length(&self) -> u16 {
        ((self.word0 >> 8) & 0xFFFF) as u16
    }

    /// Get version from word0 (bits 7-0)
    pub fn version(&self) -> u8 {
        (self.word0 & 0xFF) as u8
    }

    /// Get the total size of signature block including header
    pub fn total_size(&self) -> u16 {
        self.length()
    }

    /// Get the size of signature data (excluding 8-byte header)
    pub fn signature_data_size(&self) -> u16 {
        self.length().saturating_sub(8)
    }

    /// Check if this signature data is for ECDSA P-384 (expects 96 bytes: 48 r + 48 s)
    pub fn is_ecdsa_size(&self) -> bool {
        self.signature_data_size() == 96
    }

    /// Check if this signature data is for ML-DSA-87
    pub fn is_mldsa_size(&self) -> bool {
        // ML-DSA-87 signatures are variable length but typically around 4627 bytes
        let size = self.signature_data_size();
        (4000..=5000).contains(&size) // Reasonable range for ML-DSA-87, search says ~4564 bytes.
    }
}

// Certificate format per Tables 168-169
#[repr(C)]
#[derive(Clone, Copy)]
pub struct AhabCertificateHeaderRaw {
    // Word 0: Tag (31-24), Length (23-8), Version (7-0)
    pub word0: u32, // Tag(31-24) | Length(23-8) | Version(7-0)
    // Word 1: Perm (31-16), Signature offset (15-0)
    pub word1: u32, // Permissions(31-16) | Signature offset(15-0)
    // Word 2-4: Permission data (96 bits = 12 bytes)
    pub perm_data: [u8; 12], // 96 bits of complementary information for debug auth
    // Word 5: Fuse version (8 bits, position TODO) + reserved (24 bits)
    pub fuse_version_word: u32, // Word 5: fuse version field (bit layout TBD)
    // Word 6-9: UUID (128 bits = 16 bytes)
    pub uuid: [u8; 16], // unique ID of targeted device
}

impl AhabCertificateHeaderRaw {
    fn from_bytes(bytes: &[u8]) -> Result<Self, CertError> {
        Ok(Self {
            word0: read_u32(bytes, 0)?,
            word1: read_u32(bytes, 4)?,
            perm_data: read_array(bytes, 8)?,
            fuse_version_word: read_u32(bytes, 20)?,
            uuid: read_array(bytes, 24)?,
        })
    }

    /// Get tag from word0 (bits 31-24)
    pub fn tag(&self) -> u8 {
        (self.word0 >> 24) as u8
    }

    /// Get length from word0 (bits 23-8)
    pub fn length(&self) -> u16 {
        ((self.word0 >> 8) & 0xFFFF) as u16
    }

    /// Get version from word0 (bits 7-0)
    pub fn version(&self) -> u8 {
        (self.word0 & 0xFF) as u8
    }

    /// Get permissions from word1 (bits 31-16)
    pub fn permissions(&self) -> u16 {
        (self.word1 >> 16) as u16
    }

    /// Get signature offset from word1 (bits 15-0)
    pub fn signature_offset(&self) -> u32 {
        self.word1 & 0xFFFF
    }

    /// Check if this is a valid certificate (tag 0xAF, version 0x02)
    pub fn is_valid(&self) -> bool {
        self.tag() == 0xAF && self.version() == 0x02
    }

    /// Get permission data as slice  
    pub fn perm_data_slice(&self) -> &[u8] {
        &self.perm_data
    }

    /// Check if permissions are valid (no validation needed without perm_inv)
    pub fn permissions_valid(&self) -> bool {
        true // No perm_inv field to validate against
    }

    /// Get fuse version (bit layout TODO - assuming lower 8 bits for now)
    pub fn fuse_version(&self) -> u8 {
        (self.fuse_version_word & 0xFF) as u8
    }
}

fn check_aligned_4(bytes: &[u8]) -> Result<(), CertError> {
    if (bytes.as_ptr() as usize).is_multiple_of(4) {
        Ok(())
    } else {
        Err(CertError::Align)
    }
}

/// `len` bytes of `bytes` from `offset`, or [`CertError::Bounds`] if they do not fit.
fn get_range(bytes: &[u8], offset: usize, len: usize) -> Result<&[u8], CertError> {
    bytes.get(offset..checked_end(offset, len)?).ok_or(CertError::Bounds)
}

fn read_array<const N: usize>(bytes: &[u8], offset: usize) -> Result<[u8; N], CertError> {
    get_range(bytes, offset, N)?.try_into().map_err(|_| CertError::Bounds)
}

/// Little-endian `u32` at `offset`: the AHAB byte order, and the order the Cortex-M33 reads.
fn read_u32(bytes: &[u8], offset: usize) -> Result<u32, CertError> {
    read_array(bytes, offset).map(u32::from_le_bytes)
}

#[inline(always)]
fn checked_end(start: usize, len: usize) -> Result<usize, CertError> {
    start.checked_add(len).ok_or(CertError::Bounds)
}

/// Parse the AHAB container at `container_offset` in `image`, returning structured views of its components. Used to
/// derive the SRK array table to compute RoTKH hashes.
/// If the certificate is absent (SRK-only mode), `cert` is `None`. The signature block is still required in SRK-only
/// mode to provide the signature offset and SRK array offset.
pub fn parse_ahab_container(image: &[u8], container_offset: u32) -> Result<AhabParsed<'_>, CertError> {
    let start_offset = container_offset as usize;
    let header_bytes = get_range(image, start_offset, size_of::<AhabContainerHeaderRaw>())?;
    check_aligned_4(header_bytes)?;
    let ch = AhabContainerHeaderRaw::from_bytes(header_bytes)?;

    if ch.tag() != 0x87 {
        return Err(CertError::Tag);
    }

    if ch.version() != 0x02 {
        return Err(CertError::Version);
    }
    let total = ch.length() as usize;
    if total == 0 {
        return Err(CertError::Bounds);
    }
    // The whole container. All offsets below are relative to its start, and every component must fit in it.
    let container = get_range(image, start_offset, total)?;

    // Image array begins after header; calculate length from sigblk_offset
    let sigblk_offset = ch.signature_block_offset() as usize;
    if sigblk_offset < size_of::<AhabContainerHeaderRaw>() {
        return Err(CertError::Bounds);
    }
    let sigblk_bytes = get_range(container, sigblk_offset, size_of::<AhabSignatureBlockRaw>())?;
    let images_len = ch.image_count() as usize;
    if images_len == 0 || images_len > 3 {
        return Err(CertError::Bounds); // We want at least one executable image, AHAB supports up to 3 images.
    }
    let images_size = images_len
        .checked_mul(size_of::<AhabImageEntryRaw>())
        .ok_or(CertError::Bounds)?;
    if checked_end(size_of::<AhabContainerHeaderRaw>(), images_size)? > sigblk_offset {
        return Err(CertError::Bounds);
    }
    let images = get_range(container, size_of::<AhabContainerHeaderRaw>(), images_size)?;

    // Signature block
    check_aligned_4(sigblk_bytes)?;
    let sigblk = AhabSignatureBlockRaw::from_bytes(sigblk_bytes)?;

    if sigblk.tag() != 0x90 || sigblk.version() != 0x01 {
        return Err(CertError::Tag);
    }

    // SRK array
    let srk_array_offset = sigblk.srk_array_offset() as usize;
    let srk_start = checked_end(sigblk_offset, srk_array_offset)?;
    let srk_hdr_bytes = get_range(container, srk_start, size_of::<AhabSrkArrayHeaderRaw>())?;
    check_aligned_4(srk_hdr_bytes)?;
    // Method 1: Use SRK array header's own length field
    let srk_hdr = AhabSrkArrayHeaderRaw::from_bytes(srk_hdr_bytes)?;
    let srk_header_len = srk_hdr.length() as usize;

    // Method 2: Calculate from offsets (signature_offset - srk_array_offset)
    let sig_offset = sigblk.signature_offset() as usize;
    let sig_start = checked_end(sigblk_offset, sig_offset)?;
    if sig_start > total {
        return Err(CertError::Bounds);
    }
    let srk_offset_len = sig_offset.saturating_sub(srk_array_offset);

    // Use the smaller of the two, so the SRK array never runs into the signature.
    let srk_array = get_range(container, srk_start, core::cmp::min(srk_header_len, srk_offset_len))?;

    // Certificate
    // Note that certificate may be absent (SRK-only mode), it is optional.
    let cert = if sigblk.cert_offset() == 0 {
        // SRK-only mode: no certificate present
        None
    } else {
        let cert_start = checked_end(sigblk_offset, sigblk.cert_offset() as usize)?;
        let cert_hdr_bytes = get_range(container, cert_start, size_of::<AhabCertificateHeaderRaw>())?;
        check_aligned_4(cert_hdr_bytes)?;
        // Read certificate header to get its total length
        let cert_hdr = AhabCertificateHeaderRaw::from_bytes(cert_hdr_bytes)?;

        if cert_hdr.tag() != 0xAF || cert_hdr.version() != 0x02 {
            return Err(CertError::Tag);
        }
        Some(get_range(container, cert_start, cert_hdr.length() as usize)?)
    };

    // Signatures
    let sig_hdr_bytes = get_range(container, sig_start, size_of::<AhabSignatureHeaderRaw>())?;
    check_aligned_4(sig_hdr_bytes)?;
    // Read signature header to measure length
    let sig_hdr = AhabSignatureHeaderRaw::from_bytes(sig_hdr_bytes)?;

    if sig_hdr.tag() != 0xD8 || sig_hdr.version() != 0x00 {
        return Err(CertError::Tag);
    }
    let sig = get_range(container, sig_start, sig_hdr.length() as usize)?;
    defmt_or_log::trace!(
        "Parsed AHAB container: images={}, srk_array_len={}, cert_len={}, sig_len={}",
        images_len,
        srk_array.len(),
        cert.map_or(0, <[u8]>::len),
        sig.len()
    );
    Ok(AhabParsed {
        container: ch,
        images,
        images_count: images_len,
        sigblk,
        srk_array,
        cert,
        sig,
    })
}

/// Deeper parsers: SRK array, certificate internals, signatures
///
/// Parse SRK array: expects header followed by arrays of table offsets and data offsets.
pub fn parse_srk_array(srk_array: &[u8]) -> Result<ParsedSrkArray<'_>, CertError> {
    if srk_array.len() < size_of::<AhabSrkArrayHeaderRaw>() + 16 {
        return Err(CertError::Bounds);
    }
    check_aligned_4(srk_array)?;

    let hdr = AhabSrkArrayHeaderRaw::from_bytes(srk_array)?;

    if hdr.tag() != 0x5A || hdr.version() != 0x00 {
        return Err(CertError::Tag);
    }

    if hdr.srk_table_count() != 2 {
        return Err(CertError::Bounds);
    } // Only hybrid mode supported (ECDSA + ML-DSA)

    // Sequential layout: ECDSA table starts immediately after header
    let ecdsa_tbl_offset = size_of::<AhabSrkArrayHeaderRaw>();
    let ecdsa_table = parse_srk_table(srk_array, ecdsa_tbl_offset)?;

    // Parse ML-DSA table (table 1) - starts after ECDSA table + ECDSA data
    // Find ECDSA data size first
    let ecdsa_data_offset = checked_end(ecdsa_tbl_offset, ecdsa_table.raw_table_bytes.len())?;
    let ecdsa_data_hdr_bytes = get_range(srk_array, ecdsa_data_offset, size_of::<AhabSrkDataHeaderRaw>())?;
    check_aligned_4(ecdsa_data_hdr_bytes)?;
    let ecdsa_data_hdr = AhabSrkDataHeaderRaw::from_bytes(ecdsa_data_hdr_bytes)?;
    let ecdsa_data_total_size = ecdsa_data_hdr.length() as usize;
    if ecdsa_data_total_size < size_of::<AhabSrkDataHeaderRaw>() {
        return Err(CertError::Bounds);
    }
    let mldsa_tbl_offset = checked_end(ecdsa_data_offset, ecdsa_data_total_size)?;
    if mldsa_tbl_offset > srk_array.len() {
        return Err(CertError::Bounds);
    }

    let mldsa_table = parse_srk_table(srk_array, mldsa_tbl_offset)?;
    defmt_or_log::trace!(
        "Parsed SRK array: ECDSA records={}, ML-DSA records={}",
        ecdsa_table.hdr.record_count(),
        mldsa_table.hdr.record_count()
    );
    Ok(ParsedSrkArray {
        hdr,
        ecdsa_table,
        mldsa_table,
    })
}

/// Parse the SRK table at `offset` in the SRK array: a header followed by up to 4 SRK records.
fn parse_srk_table(srk_array: &[u8], offset: usize) -> Result<ParsedSrkTable<'_>, CertError> {
    let hdr_bytes = get_range(srk_array, offset, size_of::<AhabSrkTableHeaderRaw>())?;
    check_aligned_4(hdr_bytes)?;
    let hdr = AhabSrkTableHeaderRaw::from_bytes(hdr_bytes)?;

    if hdr.tag() != 0xD7 || hdr.version() != 0x43 {
        return Err(CertError::Tag);
    }
    let rec_count = hdr.record_count();
    if rec_count > 4 {
        return Err(CertError::Bounds);
    }

    // Check if the table fits within bounds
    let total_size = checked_end(
        size_of::<AhabSrkTableHeaderRaw>(),
        rec_count
            .checked_mul(size_of::<AhabSrkRecordRaw>())
            .ok_or(CertError::Bounds)?,
    )?;

    Ok(ParsedSrkTable {
        hdr,
        raw_table_bytes: get_range(srk_array, offset, total_size)?,
    })
}

/// Derive RKTH values for both ECDSA and ML-DSA from the AHAB container's SRK array. Returns the leftmost 48 bytes of the SHA-512 digest of the complete SRK table (header + records) for each algorithm.
/// `container_offset` is relative to the start of `image`; all parsed data must fit within that slice.
pub fn derive_image_rkth_pair<'d>(
    mut peri: Peri<'d, peripherals::SGI0>,
    image: &[u8],
    container_offset: u32,
) -> Result<(Rkth, Rkth), DeriveError> {
    let ahab = parse_ahab_container(image, container_offset)?;
    let srk_parsed = parse_srk_array(ahab.srk_array)?;

    // Derive ECDSA RKTH from complete ECDSA table (header + records)
    let ecdsa_rkth = sha512_rkth_48(peri.reborrow(), srk_parsed.ecdsa_table.raw_table_bytes)
        .map(Rkth)
        .ok_or(DeriveError::Hash)?;

    // Derive ML-DSA RKTH from complete ML-DSA table (header + records)
    let mldsa_rkth = sha512_rkth_48(peri.reborrow(), srk_parsed.mldsa_table.raw_table_bytes)
        .map(Rkth)
        .ok_or(DeriveError::Hash)?;

    Ok((ecdsa_rkth, mldsa_rkth))
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum DeriveError {
    Cert(CertError),
    Hash,
}

impl From<CertError> for DeriveError {
    fn from(v: CertError) -> Self {
        Self::Cert(v)
    }
}
