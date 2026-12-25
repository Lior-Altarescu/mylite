// Query attributes are optional metadata. Stock MySQL does not expose their
// contents to SQL without the query_attributes component.
use super::*;

pub const CLIENT_CONNECT_ATTRS: u32 = 1 << 20;
pub const CLIENT_QUERY_ATTRIBUTES: u32 = 1 << 27;
pub const PARAMETER_COUNT_AVAILABLE: u64 = 8;
const MALFORMED: &str = "1835 HY000 Malformed communication packet";

impl Reader<'_> {
    fn encoded_length(&mut self) -> Result<usize> {
        let n = match self.number(1)? {
            252 => self.number(2)?,
            253 => self.number(3)?,
            254 => self.number(8)?,
            251 | 255 => return Err(MALFORMED.into()),
            n => n,
        };
        usize::try_from(n).map_err(|_| MALFORMED.into())
    }
    pub fn connection_attributes(&mut self) -> Result<Vec<(String, String)>> {
        let size = self.encoded_length()?;
        if size > 65535 {
            return Err(MALFORMED.into());
        }
        let mut block = Reader(self.take(size)?);
        let mut pairs = vec![];
        while !block.0.is_empty() {
            let name_len = block.encoded_length()?;
            let name = block.take(name_len)?;
            let value_len = block.encoded_length()?;
            let value = block.take(value_len)?;
            // Default performance_schema_session_connect_attrs_size is 512 bytes.
            if size - block.0.len() <= 512 {
                pairs.push((
                    String::from_utf8_lossy(name).into_owned(),
                    String::from_utf8_lossy(value).into_owned(),
                ));
            }
        }
        Ok(pairs)
    }
    pub fn binding_count(&mut self) -> Result<usize> {
        let n = self.encoded_length()?;
        if n > u16::MAX as usize {
            return Err(MALFORMED.into());
        }
        Ok(n)
    }
    pub fn binding_type(&mut self, named: bool) -> Result<u16> {
        let ty = self.number(2)? as u16;
        if named {
            let size = self.encoded_length()?;
            self.take(size)?;
        }
        Ok(ty)
    }
    // Skip binary values without interpreting bytes as SQL or UTF-8.
    pub fn skip_attribute(&mut self, ty: u16) -> Result<()> {
        let size = match ty & 255 {
            6 => 0,
            1 => 1,
            2 | 13 => 2,
            3 | 4 | 9 => 4,
            5 | 8 => 8,
            7 | 10..=12 => self.number(1)? as usize,
            0 | 15 | 16 | 245..=255 => self.encoded_length()?,
            _ => return Err(MALFORMED.into()),
        };
        self.take(size)?;
        Ok(())
    }
    fn query_attributes(&mut self) -> Result<()> {
        let count = self.binding_count()?;
        if self.encoded_length()? != 1 {
            return Err(MALFORMED.into());
        }
        if count == 0 {
            return Ok(());
        }
        let nulls = self.take(count.div_ceil(8))?;
        if self.number(1)? != 1 {
            return Err(MALFORMED.into());
        }
        let types = (0..count)
            .map(|_| self.binding_type(true))
            .collect::<Result<Vec<_>>>()?;
        for (i, ty) in types.into_iter().enumerate() {
            if nulls[i / 8] & (1 << (i % 8)) == 0 {
                self.skip_attribute(ty)?
            }
        }
        Ok(())
    }
}

// Strip the metadata before multi-statement splitting and KILL dispatch.
pub fn strip_query_header(packet: &mut Vec<u8>) -> Result<()> {
    let mut input = Reader(&packet[1..]);
    input.query_attributes().map_err(|_| MALFORMED.to_owned())?;
    let sql_start = packet.len() - input.0.len();
    packet.drain(1..sql_start);
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn connection_attributes_keep_only_complete_pairs_within_budget() {
        let mut block = vec![1, b'a', 0, 1, b'b', 252, 249, 1];
        block.extend([b'x'; 505]);
        let mut packet = vec![252, 1, 2];
        packet.extend(block);
        let attrs = Reader(&packet).connection_attributes().unwrap();
        assert_eq!(attrs, vec![("a".to_owned(), String::new())]);
        assert!(Reader(&[3, 1, b'x', 2]).connection_attributes().is_err());
        assert!(Reader(&[252, 0, 2, 1]).connection_attributes().is_err());
    }
    #[test]
    fn ignores_opaque_values_and_preserves_sql() {
        let mut p = vec![
            3, 2, 1, 2, 1, 252, 0, 1, b'a', 6, 0, 1, b'b', 3, 255, 0, b';',
        ];
        p.extend(b"SELECT 1");
        strip_query_header(&mut p).unwrap();
        assert_eq!(p, b"\x03SELECT 1");
    }
    #[test]
    fn rejects_incomplete_headers() {
        for mut packet in [
            vec![3],
            vec![3, 0, 2],
            vec![3, 1, 1, 0, 1, 253, 0, 0, 9],
            vec![3, 254, 255, 255, 255, 255, 255, 255, 255, 255, 1],
        ] {
            assert!(strip_query_header(&mut packet).is_err());
        }
    }
}
