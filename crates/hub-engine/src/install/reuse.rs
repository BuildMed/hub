//! What an installed build and `staging\` still hold that an update can use,
//! and clearing out what nothing can (#20).

use std::io::{Read, Seek, SeekFrom};
use std::path::Path;

use super::fs::{Fs, FsError};
use super::{InstallError, Machine, ProductLock, STAGING, at, read_limited};
use crate::descriptor::{BuildDescriptor, HUB_FOLDER, MAX_DESCRIPTOR_LEN};
use crate::digest::Blake3Digest;
use crate::download::Reuse;
use crate::id::ProductId;

impl<F: Fs + Clone + 'static> Machine<F> {
    /// The chunks of `product`'s active build in `library`, for
    /// [`Options::reuse`](crate::download::Options::reuse). `None` if there is
    /// no build or its descriptor can't be read: then everything is fetched.
    ///
    /// It holds the build's folder open, so drop it before activating.
    pub fn reusable(&self, library: &Path, product: &ProductId) -> Option<Reuse> {
        let receipt = self.receipt(library, product).ok()??;
        let lib = self.fs.open_path(library).ok()?;
        let build = self.open_build(&lib, product, receipt.build()).ok()?;
        let hub = self.fs.open_dir(&build, HUB_FOLDER).ok()?;
        let (file, _) = self.fs.open_read(&hub, "descriptor.json").ok()?;
        let bytes = read_limited(file, MAX_DESCRIPTOR_LEN).ok()?;
        let installed = BuildDescriptor::parse(&bytes).ok()?;
        let paths: Vec<Vec<String>> = installed
            .files()
            .iter()
            .map(|f| f.path().segments().map(str::to_owned).collect())
            .collect();
        let fs = self.fs.clone();
        Some(Reuse::new(&installed, move |file, offset, length| {
            let (name, folders) = paths.get(file)?.split_last()?;
            let mut dir = None;
            for folder in folders {
                dir = Some(fs.open_dir(dir.as_ref().unwrap_or(&build), folder).ok()?);
            }
            let (mut file, _) = fs.open_read(dir.as_ref().unwrap_or(&build), name).ok()?;
            let mut bytes = vec![0; length];
            file.seek(SeekFrom::Start(offset)).ok()?;
            file.read_exact(&mut bytes).ok()?;
            Some(bytes)
        }))
    }
}

impl<F: Fs> Machine<F> {
    /// Whether `product`'s `staging\` in `library` holds anything.
    pub fn has_staging(&self, library: &Path, product: &ProductId) -> bool {
        let entries = || {
            let lib = self.fs.open_path(library)?;
            let dir = self.fs.open_dir(&lib, product.as_str())?;
            self.fs.list(&self.fs.open_dir(&dir, STAGING)?)
        };
        entries().is_ok_and(|entries| !entries.is_empty())
    }

    /// Removes everything in the product's `staging\` in `library` but the
    /// folders of the descriptors in `keep`: downloads that nothing will
    /// resume, such as a stopped one for a build that has been replaced.
    /// Returns how many entries went.
    pub fn collect_staging(
        &self,
        lock: &ProductLock,
        library: &Path,
        keep: &[Blake3Digest],
    ) -> Result<usize, InstallError> {
        let product_path = library.join(lock.product().as_str());
        let lib = self.fs.open_path(library).map_err(at(library))?;
        let staging = match self
            .fs
            .open_dir(&lib, lock.product().as_str())
            .and_then(|dir| self.fs.open_dir(&dir, STAGING))
        {
            Ok(dir) => dir,
            Err(FsError::NotFound) => return Ok(0),
            Err(e) => return Err(at(&product_path)(e)),
        };
        let keep: Vec<String> = keep.iter().map(ToString::to_string).collect();
        let mut removed = 0;
        for entry in self.fs.list(&staging).map_err(at(&product_path))? {
            if keep.contains(&entry.name) {
                continue;
            }
            match self.fs.remove(&staging, &entry.name) {
                Ok(()) => removed += 1,
                Err(FsError::NotFound) => {}
                Err(e) => return Err(at(&product_path.join(STAGING))(e)),
            }
        }
        Ok(removed)
    }
}
