use std::io::{self, Read};

#[derive(Debug, PartialEq, Eq)]
pub(super) enum BoundedPackageReadError {
    Io,
    Oversized,
}

pub(super) fn read_bounded_package(
    reader: &mut impl Read,
    output: &mut [u8],
) -> Result<usize, BoundedPackageReadError> {
    let mut length = 0;
    while length < output.len() {
        let count = read_retrying_interrupted(reader, &mut output[length..])
            .map_err(|_| BoundedPackageReadError::Io)?;
        if count == 0 {
            break;
        }
        length += count;
    }
    if length == output.len() {
        let mut extra = [0; 1];
        if read_retrying_interrupted(reader, &mut extra).map_err(|_| BoundedPackageReadError::Io)?
            != 0
        {
            return Err(BoundedPackageReadError::Oversized);
        }
    }
    Ok(length)
}

fn read_retrying_interrupted(reader: &mut impl Read, output: &mut [u8]) -> io::Result<usize> {
    loop {
        match reader.read(output) {
            Err(error) if error.kind() == io::ErrorKind::Interrupted => continue,
            result => return result,
        }
    }
}

#[cfg(test)]
mod tests {
    use super::{read_bounded_package, BoundedPackageReadError};
    use std::io::{self, Cursor, ErrorKind, Read};

    struct InterruptOnCalls<R> {
        inner: R,
        calls: usize,
        interrupt_on: Vec<usize>,
    }

    impl<R> InterruptOnCalls<R> {
        fn new(inner: R, interrupt_on: &[usize]) -> Self {
            Self {
                inner,
                calls: 0,
                interrupt_on: interrupt_on.to_vec(),
            }
        }
    }

    impl<R: Read> Read for InterruptOnCalls<R> {
        fn read(&mut self, buffer: &mut [u8]) -> io::Result<usize> {
            self.calls += 1;
            if self.interrupt_on.contains(&self.calls) {
                return Err(io::Error::from(ErrorKind::Interrupted));
            }
            self.inner.read(buffer)
        }
    }

    #[test]
    fn bounded_reader_retries_interrupted_fill_and_exact_limit_probe() {
        let mut reader = InterruptOnCalls::new(Cursor::new(b"1234"), &[1, 3]);
        let mut output = [0; 4];
        let length = read_bounded_package(&mut reader, &mut output)
            .expect("retry interruption in fill and probe");
        assert_eq!(length, 4);
        assert_eq!(&output, b"1234");
    }

    #[test]
    fn bounded_reader_retries_interrupted_oversize_probe() {
        let mut reader = InterruptOnCalls::new(Cursor::new(b"12345"), &[2]);
        let mut output = [0; 4];
        assert_eq!(
            read_bounded_package(&mut reader, &mut output),
            Err(BoundedPackageReadError::Oversized)
        );
    }
}
