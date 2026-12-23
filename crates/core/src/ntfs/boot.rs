//! Volume geometry from the boot sector.

use super::mft::AlignedBuffer;
use super::record::{u16_at, u64_at};
use super::{Volume, unsupported};
use crate::walk::ScanError;

const MAX_CLUSTER: u64 = 2 << 20;

#[derive(Clone, Debug, PartialEq, Eq)]
pub(super) struct Geometry {
    pub cluster_size: u64,
    pub clusters: u64,
    pub record_size: usize,
    pub mft_cluster: u64,
    pub mirror_cluster: u64,
}

impl Geometry {
    pub fn read(volume: &impl Volume) -> Result<Self, ScanError> {
        let mut buffer = AlignedBuffer::new(4096);
        let boot = buffer.slice_mut(4096);
        volume.read_at(0, boot).map_err(ScanError::Root)?;
        Self::parse(boot).ok_or_else(|| unsupported("the boot sector is not valid"))
    }

    fn parse(boot: &[u8]) -> Option<Self> {
        if boot.get(3..11)? != b"NTFS    " || boot.get(510..512)? != [0x55, 0xAA] {
            return None;
        }
        let sector_size = u64::from(u16_at(boot, 0x0B)?);
        if !sector_size.is_power_of_two() || !(512..=4096).contains(&sector_size) {
            return None;
        }
        // Up to 128 sectors are stored directly, larger clusters as a negated power of two.
        let sectors_per_cluster = match boot[0x0D] {
            count @ ..=128 => u64::from(count),
            exponent => 1u64.checked_shl(256 - u32::from(exponent))?,
        };
        let cluster_size = sectors_per_cluster.checked_mul(sector_size)?;
        if !cluster_size.is_power_of_two() || cluster_size > MAX_CLUSTER {
            return None;
        }
        let record_size = match boot[0x40] as i8 {
            clusters @ 1.. => clusters as u64 * cluster_size,
            exponent => 1u64.checked_shl(u32::from(exponent.unsigned_abs()))?,
        };
        if !record_size.is_power_of_two() || !(512..=65536).contains(&record_size) {
            return None;
        }
        let sectors = u64_at(boot, 0x28)?;
        sectors
            .checked_mul(sector_size)
            .filter(|&bytes| i64::try_from(bytes).is_ok())?;
        let geometry = Self {
            cluster_size,
            clusters: sectors / sectors_per_cluster,
            record_size: record_size as usize,
            mft_cluster: u64_at(boot, 0x30)?,
            mirror_cluster: u64_at(boot, 0x38)?,
        };
        (geometry.mft_cluster < geometry.clusters).then_some(geometry)
    }

    pub fn volume_bytes(&self) -> u64 {
        self.clusters * self.cluster_size
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn boot(sector: u16, cluster: u8, record: i8) -> Vec<u8> {
        let mut boot = vec![0; 4096];
        boot[3..11].copy_from_slice(b"NTFS    ");
        boot[510..512].copy_from_slice(&[0x55, 0xAA]);
        boot[0x0B..0x0D].copy_from_slice(&sector.to_le_bytes());
        boot[0x0D] = cluster;
        boot[0x28..0x30].copy_from_slice(&(1u64 << 30).to_le_bytes());
        boot[0x30..0x38].copy_from_slice(&4u64.to_le_bytes());
        boot[0x40] = record as u8;
        boot
    }

    fn sizes(sector: u16, cluster: u8, record: i8) -> Option<(u64, usize)> {
        Geometry::parse(&boot(sector, cluster, record))
            .map(|geometry| (geometry.cluster_size, geometry.record_size))
    }

    #[test]
    fn decodes_direct_and_negated_sizes() {
        assert_eq!(sizes(512, 8, -10), Some((4096, 1024)));
        assert_eq!(sizes(512, 1, 2), Some((512, 1024)));
        assert_eq!(sizes(4096, 1, 1), Some((4096, 4096)));
        assert_eq!(sizes(512, 0x80, -10), Some((65536, 1024)));
        assert_eq!(sizes(512, 0xF8, -10), Some((128 << 10, 1024)));
        assert_eq!(sizes(512, 0xF4, -10), Some((2 << 20, 1024)));
        assert_eq!(sizes(4096, 0xF7, -12), Some((2 << 20, 4096)));
    }

    #[test]
    fn rejects_impossible_geometry() {
        for (sector, cluster, record) in [
            (0, 8, -10),
            (256, 8, -10),
            (513, 8, -10),
            (8192, 8, -10),
            (512, 0, -10),
            (512, 3, -10),
            (512, 0xF3, -10),
            (512, 0x81, -10),
            (512, 8, 0),
            (512, 8, 3),
            (512, 8, -8),
            (512, 8, -17),
            (512, 8, -128),
            (512, 8, 127),
        ] {
            assert_eq!(
                sizes(sector, cluster, record),
                None,
                "{sector} {cluster} {record}"
            );
        }
        let mut outside = boot(512, 8, -10);
        outside[0x30..0x38].copy_from_slice(&(1u64 << 27).to_le_bytes());
        assert_eq!(Geometry::parse(&outside), None);
        let mut huge = boot(512, 8, -10);
        huge[0x28..0x30].fill(0xFF);
        assert_eq!(Geometry::parse(&huge), None);
        let mut other = boot(512, 8, -10);
        other[3..11].copy_from_slice(b"EXFAT   ");
        assert_eq!(Geometry::parse(&other), None);
    }
}
