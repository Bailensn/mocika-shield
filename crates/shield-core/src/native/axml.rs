//! 二进制 AndroidManifest.xml 的定点读取与改写。
//!
//! 仅重建字符串池、资源映射与被修改的 `application` 起始块，其余 XML 块按原字节写回；
//! 追加字符串时保留旧字符串数据与索引，并在需要新属性名时扩展资源映射。

use anyhow::{bail, Context, Result};

const RES_XML_TYPE: u16 = 0x0003;
const RES_STRING_POOL_TYPE: u16 = 0x0001;
const RES_XML_RESOURCE_MAP_TYPE: u16 = 0x0180;
const RES_XML_START_NAMESPACE_TYPE: u16 = 0x0100;
const RES_XML_START_ELEMENT_TYPE: u16 = 0x0102;
const RES_XML_END_ELEMENT_TYPE: u16 = 0x0103;

const NO_INDEX: u32 = 0xFFFF_FFFF;
const ANDROID_NAMESPACE: &str = "http://schemas.android.com/apk/res/android";

const TYPE_STRING: u8 = 0x03;
const TYPE_INT_DEC: u8 = 0x10;
const TYPE_INT_HEX: u8 = 0x11;
const TYPE_INT_BOOLEAN: u8 = 0x12;

const STRING_POOL_SORTED_FLAG: u32 = 0x0001;
const STRING_POOL_UTF8_FLAG: u32 = 0x0100;

/// Android 系统属性资源 ID：`android:name`。
pub(crate) const ATTR_NAME: u32 = 0x0101_0003;
/// Android 系统属性资源 ID：`android:value`。
const ATTR_VALUE: u32 = 0x0101_0024;
/// Android 系统属性资源 ID：`android:minSdkVersion`。
const ATTR_MIN_SDK_VERSION: u32 = 0x0101_020c;
/// Android 系统属性资源 ID：`android:extractNativeLibs`。
const ATTR_EXTRACT_NATIVE_LIBS: u32 = 0x0101_04ea;
/// Android 系统属性资源 ID：`android:appComponentFactory`。
pub(crate) const ATTR_APP_COMPONENT_FACTORY: u32 = 0x0101_057a;

fn read_u16(bytes: &[u8], offset: usize) -> Result<u16> {
    let end = offset.checked_add(2).context("AXML 偏移溢出")?;
    let slice = bytes.get(offset..end).context("AXML 数据越界")?;
    Ok(u16::from_le_bytes([slice[0], slice[1]]))
}

fn read_u32(bytes: &[u8], offset: usize) -> Result<u32> {
    let end = offset.checked_add(4).context("AXML 偏移溢出")?;
    let slice = bytes.get(offset..end).context("AXML 数据越界")?;
    Ok(u32::from_le_bytes([slice[0], slice[1], slice[2], slice[3]]))
}

fn read_u16_opt(bytes: &[u8], offset: usize) -> Option<u16> {
    let end = offset.checked_add(2)?;
    let slice = bytes.get(offset..end)?;
    Some(u16::from_le_bytes([slice[0], slice[1]]))
}

fn round_up_4(length: usize) -> Option<usize> {
    length.checked_add(3).map(|value| value & !3)
}

fn stack_is(stack: &[String], expected: &[&str]) -> bool {
    stack.len() == expected.len()
        && stack
            .iter()
            .zip(expected.iter())
            .all(|(actual, expected)| actual == expected)
}

fn push_utf8_length(out: &mut Vec<u8>, length: usize) -> Result<()> {
    if length > 0x7fff {
        bail!("字符串池 UTF-8 长度超出支持范围");
    }
    if length > 0x7f {
        out.push(0x80 | ((length >> 8) as u8));
        out.push((length & 0xff) as u8);
    } else {
        out.push(length as u8);
    }
    Ok(())
}

fn push_utf16_length(out: &mut Vec<u8>, length: usize) -> Result<()> {
    if length > 0x7fff_ffff {
        bail!("字符串池 UTF-16 长度超出支持范围");
    }
    if length > 0x7fff {
        out.extend_from_slice(&(0x8000 | ((length >> 16) as u16)).to_le_bytes());
        out.extend_from_slice(&((length & 0xffff) as u16).to_le_bytes());
    } else {
        out.extend_from_slice(&(length as u16).to_le_bytes());
    }
    Ok(())
}

fn decode_utf8_string(data: &[u8], offset: usize) -> Option<String> {
    let mut position = offset;
    let first = *data.get(position)?;
    position = position.checked_add(1)?;
    if first & 0x80 != 0 {
        data.get(position)?;
        position = position.checked_add(1)?;
    }
    let marker = *data.get(position)?;
    position = position.checked_add(1)?;
    let byte_length = if marker & 0x80 != 0 {
        let low = *data.get(position)?;
        position = position.checked_add(1)?;
        (usize::from(marker & 0x7f) << 8) | usize::from(low)
    } else {
        usize::from(marker)
    };
    let end = position.checked_add(byte_length)?;
    let content = data.get(position..end)?;
    if *data.get(end)? != 0 {
        return None;
    }
    std::str::from_utf8(content).ok().map(str::to_owned)
}

fn decode_utf16_string(data: &[u8], offset: usize) -> Option<String> {
    let mut position = offset;
    let first = read_u16_opt(data, position)?;
    position = position.checked_add(2)?;
    let unit_length = if first & 0x8000 != 0 {
        let second = read_u16_opt(data, position)?;
        position = position.checked_add(2)?;
        (usize::from(first & 0x7fff) << 16) | usize::from(second)
    } else {
        usize::from(first)
    };
    let byte_length = unit_length.checked_mul(2)?;
    let end = position.checked_add(byte_length)?;
    let content = data.get(position..end)?;
    if read_u16_opt(data, end)? != 0 {
        return None;
    }
    let units = content
        .chunks_exact(2)
        .map(|pair| u16::from_le_bytes([pair[0], pair[1]]));
    let mut result = String::new();
    for character in char::decode_utf16(units) {
        result.push(character.ok()?);
    }
    Some(result)
}

struct StringPool {
    raw: Vec<u8>,
    flags: u32,
    utf8: bool,
    offsets: Vec<u32>,
    style_offsets: Vec<u32>,
    data: Vec<u8>,
    style_data: Vec<u8>,
    decoded: Vec<Option<String>>,
    dirty: bool,
}

impl StringPool {
    fn parse(raw: Vec<u8>) -> Result<Self> {
        if raw.len() < 28 {
            bail!("AndroidManifest.xml 字符串池块过短");
        }
        let chunk_type = read_u16(&raw, 0)?;
        let header_size = read_u16(&raw, 2)?;
        let size = read_u32(&raw, 4)? as usize;
        if chunk_type != RES_STRING_POOL_TYPE || header_size != 28 || size != raw.len() {
            bail!("AndroidManifest.xml 字符串池块头无效");
        }
        let count = read_u32(&raw, 8)? as usize;
        let style_count = read_u32(&raw, 12)? as usize;
        let flags = read_u32(&raw, 16)?;
        let strings_start = read_u32(&raw, 20)? as usize;
        let styles_start = read_u32(&raw, 24)? as usize;
        let offsets_bytes = count.checked_mul(4).context("字符串池偏移表溢出")?;
        let style_offsets_bytes = style_count.checked_mul(4).context("字符串池样式表溢出")?;
        let offsets_end = 28usize
            .checked_add(offsets_bytes)
            .and_then(|value| value.checked_add(style_offsets_bytes))
            .context("字符串池偏移表溢出")?;
        if strings_start < offsets_end || strings_start > size {
            bail!("AndroidManifest.xml 字符串池数据区偏移无效");
        }
        let (data_end, style_data) = if style_count > 0 {
            if styles_start < strings_start || styles_start > size {
                bail!("AndroidManifest.xml 字符串池样式区偏移无效");
            }
            (styles_start, raw[styles_start..size].to_vec())
        } else {
            (size, Vec::new())
        };
        let mut offsets = Vec::with_capacity(count);
        for index in 0..count {
            offsets.push(read_u32(&raw, 28 + index * 4)?);
        }
        let mut style_offsets = Vec::with_capacity(style_count);
        for index in 0..style_count {
            style_offsets.push(read_u32(&raw, 28 + offsets_bytes + index * 4)?);
        }
        let data = raw[strings_start..data_end].to_vec();
        let utf8 = flags & STRING_POOL_UTF8_FLAG != 0;
        let mut decoded = Vec::with_capacity(count);
        for offset in &offsets {
            let position = *offset as usize;
            if position >= data.len() {
                bail!("AndroidManifest.xml 字符串池偏移越界");
            }
            decoded.push(decode_string(&data, position, utf8));
        }
        Ok(Self {
            raw,
            flags,
            utf8,
            offsets,
            style_offsets,
            data,
            style_data,
            decoded,
            dirty: false,
        })
    }

    fn count(&self) -> usize {
        self.offsets.len()
    }

    fn try_string(&self, index: u32) -> Option<&str> {
        self.decoded.get(index as usize).and_then(Option::as_deref)
    }

    fn string(&self, index: u32) -> Result<&str> {
        self.try_string(index)
            .with_context(|| format!("AXML 字符串索引 {index} 无效或内容无法解码"))
    }

    fn find_string(&self, value: &str) -> Option<u32> {
        self.decoded
            .iter()
            .position(|item| item.as_deref() == Some(value))
            .and_then(|index| u32::try_from(index).ok())
    }

    fn append(&mut self, value: &str) -> Result<u32> {
        let mut encoded = Vec::new();
        if self.utf8 {
            let utf16_length = value.encode_utf16().count();
            let byte_length = value.len();
            push_utf8_length(&mut encoded, utf16_length)?;
            push_utf8_length(&mut encoded, byte_length)?;
            encoded.extend_from_slice(value.as_bytes());
            encoded.push(0);
        } else {
            let units: Vec<u16> = value.encode_utf16().collect();
            push_utf16_length(&mut encoded, units.len())?;
            for unit in units {
                encoded.extend_from_slice(&unit.to_le_bytes());
            }
            encoded.extend_from_slice(&0u16.to_le_bytes());
        }
        let offset = u32::try_from(self.data.len()).context("字符串池数据偏移超出 u32 范围")?;
        self.offsets.push(offset);
        self.data.extend_from_slice(&encoded);
        let index = u32::try_from(self.offsets.len() - 1).context("字符串池索引超出 u32 范围")?;
        self.decoded.push(Some(value.to_string()));
        // 追加后字符串池不再保证有序，必须清除 SORTED_FLAG 且保持旧索引不变。
        self.flags &= !STRING_POOL_SORTED_FLAG;
        self.dirty = true;
        Ok(index)
    }

    fn serialize(&self) -> Result<Vec<u8>> {
        if !self.dirty {
            return Ok(self.raw.clone());
        }
        let count = u32::try_from(self.offsets.len()).context("字符串池数量超出 u32 范围")?;
        let style_count =
            u32::try_from(self.style_offsets.len()).context("字符串池样式数量超出 u32 范围")?;
        let offsets_length = self
            .offsets
            .len()
            .checked_add(self.style_offsets.len())
            .and_then(|count| count.checked_mul(4))
            .context("字符串池偏移表溢出")?;
        let strings_start = 28usize
            .checked_add(offsets_length)
            .context("字符串池大小溢出")?;
        let data_padded = round_up_4(self.data.len()).context("字符串池数据过大")?;
        let style_padded = round_up_4(self.style_data.len()).context("字符串池样式数据过大")?;
        let styles_start = if self.style_offsets.is_empty() {
            0
        } else {
            strings_start
                .checked_add(data_padded)
                .context("字符串池大小溢出")?
        };
        let size = strings_start
            .checked_add(data_padded)
            .and_then(|value| value.checked_add(style_padded))
            .context("字符串池大小溢出")?;
        let size_field = u32::try_from(size).context("字符串池超过 4GiB 上限")?;
        let strings_start_field = u32::try_from(strings_start).context("字符串池超过 4GiB 上限")?;
        let styles_start_field = u32::try_from(styles_start).context("字符串池超过 4GiB 上限")?;
        let flags = self.flags & !STRING_POOL_SORTED_FLAG;
        let mut out = Vec::with_capacity(size);
        out.extend_from_slice(&RES_STRING_POOL_TYPE.to_le_bytes());
        out.extend_from_slice(&28u16.to_le_bytes());
        out.extend_from_slice(&size_field.to_le_bytes());
        out.extend_from_slice(&count.to_le_bytes());
        out.extend_from_slice(&style_count.to_le_bytes());
        out.extend_from_slice(&flags.to_le_bytes());
        out.extend_from_slice(&strings_start_field.to_le_bytes());
        out.extend_from_slice(&styles_start_field.to_le_bytes());
        for offset in &self.offsets {
            out.extend_from_slice(&offset.to_le_bytes());
        }
        for offset in &self.style_offsets {
            out.extend_from_slice(&offset.to_le_bytes());
        }
        out.extend_from_slice(&self.data);
        out.resize(strings_start + data_padded, 0);
        if !self.style_offsets.is_empty() {
            out.extend_from_slice(&self.style_data);
            out.resize(size, 0);
        }
        debug_assert_eq!(out.len(), size);
        Ok(out)
    }
}

fn decode_string(data: &[u8], offset: usize, utf8: bool) -> Option<String> {
    if utf8 {
        decode_utf8_string(data, offset)
    } else {
        decode_utf16_string(data, offset)
    }
}

struct ResourceMap {
    raw: Vec<u8>,
    entries: Vec<u32>,
    dirty: bool,
}

impl ResourceMap {
    fn parse(raw: Vec<u8>) -> Result<Self> {
        if raw.len() < 8 {
            bail!("AndroidManifest.xml 资源映射块过短");
        }
        let chunk_type = read_u16(&raw, 0)?;
        let header_size = read_u16(&raw, 2)?;
        let size = read_u32(&raw, 4)? as usize;
        if chunk_type != RES_XML_RESOURCE_MAP_TYPE || header_size != 8 || size != raw.len() {
            bail!("AndroidManifest.xml 资源映射块头无效");
        }
        if (size - 8) % 4 != 0 {
            bail!("AndroidManifest.xml 资源映射长度无效");
        }
        let count = (size - 8) / 4;
        let mut entries = Vec::with_capacity(count);
        for index in 0..count {
            entries.push(read_u32(&raw, 8 + index * 4)?);
        }
        Ok(Self {
            raw,
            entries,
            dirty: false,
        })
    }

    fn entry(&self, index: u32) -> Option<u32> {
        self.entries.get(index as usize).copied()
    }

    fn serialize(&self) -> Result<Vec<u8>> {
        if !self.dirty {
            return Ok(self.raw.clone());
        }
        let size = self
            .entries
            .len()
            .checked_mul(4)
            .and_then(|value| value.checked_add(8))
            .context("资源映射大小溢出")?;
        let size_field = u32::try_from(size).context("资源映射超过 4GiB 上限")?;
        let mut out = Vec::with_capacity(size);
        out.extend_from_slice(&RES_XML_RESOURCE_MAP_TYPE.to_le_bytes());
        out.extend_from_slice(&8u16.to_le_bytes());
        out.extend_from_slice(&size_field.to_le_bytes());
        for entry in &self.entries {
            out.extend_from_slice(&entry.to_le_bytes());
        }
        Ok(out)
    }
}

#[derive(Debug, Clone)]
struct Attribute {
    namespace_uri: u32,
    name: u32,
    raw_value: u32,
    value_size: u16,
    res0: u8,
    data_type: u8,
    data: u32,
    extra: Vec<u8>,
}

impl Attribute {
    fn serialize(&self, attribute_size: u16) -> Vec<u8> {
        let size = usize::from(attribute_size);
        let mut out = Vec::with_capacity(size);
        out.extend_from_slice(&self.namespace_uri.to_le_bytes());
        out.extend_from_slice(&self.name.to_le_bytes());
        out.extend_from_slice(&self.raw_value.to_le_bytes());
        out.extend_from_slice(&self.value_size.to_le_bytes());
        out.push(self.res0);
        out.push(self.data_type);
        out.extend_from_slice(&self.data.to_le_bytes());
        out.extend_from_slice(&self.extra);
        if out.len() > size {
            out.truncate(size);
        } else {
            out.resize(size, 0);
        }
        out
    }
}

#[derive(Debug, Clone)]
struct StartElement {
    header_size: u16,
    line_number: u32,
    comment: u32,
    namespace_uri: u32,
    name: u32,
    attribute_start: u16,
    attribute_size: u16,
    id_index: u16,
    class_index: u16,
    style_index: u16,
    attributes: Vec<Attribute>,
    node_extra: Vec<u8>,
    attribute_padding: Vec<u8>,
    trailing: Vec<u8>,
}

impl StartElement {
    fn serialize(&self) -> Result<Vec<u8>> {
        let header_size = usize::from(self.header_size);
        let attribute_start = usize::from(self.attribute_start);
        let attribute_size = usize::from(self.attribute_size);
        let attributes_bytes = attribute_size
            .checked_mul(self.attributes.len())
            .context("AXML 元素属性区溢出")?;
        let size = header_size
            .checked_add(attribute_start)
            .and_then(|value| value.checked_add(attributes_bytes))
            .and_then(|value| value.checked_add(self.trailing.len()))
            .context("AXML 元素大小溢出")?;
        let size_field = u32::try_from(size).context("AXML 元素超过 4GiB 上限")?;
        let attribute_count =
            u16::try_from(self.attributes.len()).context("AXML 元素属性数量超过 u16 上限")?;
        let mut out = Vec::with_capacity(size);
        out.extend_from_slice(&RES_XML_START_ELEMENT_TYPE.to_le_bytes());
        out.extend_from_slice(&self.header_size.to_le_bytes());
        out.extend_from_slice(&size_field.to_le_bytes());
        out.extend_from_slice(&self.line_number.to_le_bytes());
        out.extend_from_slice(&self.comment.to_le_bytes());
        out.extend_from_slice(&self.node_extra);
        out.extend_from_slice(&self.namespace_uri.to_le_bytes());
        out.extend_from_slice(&self.name.to_le_bytes());
        out.extend_from_slice(&self.attribute_start.to_le_bytes());
        out.extend_from_slice(&self.attribute_size.to_le_bytes());
        out.extend_from_slice(&attribute_count.to_le_bytes());
        out.extend_from_slice(&self.id_index.to_le_bytes());
        out.extend_from_slice(&self.class_index.to_le_bytes());
        out.extend_from_slice(&self.style_index.to_le_bytes());
        out.extend_from_slice(&self.attribute_padding);
        for attribute in &self.attributes {
            out.extend_from_slice(&attribute.serialize(self.attribute_size));
        }
        out.extend_from_slice(&self.trailing);
        debug_assert_eq!(out.len(), size);
        Ok(out)
    }
}

fn parse_start_element(chunk: &[u8]) -> Result<StartElement> {
    if chunk.len() < 8 {
        bail!("AXML 起始元素块过短");
    }
    let chunk_type = read_u16(chunk, 0)?;
    let header_size = read_u16(chunk, 2)?;
    let size = read_u32(chunk, 4)? as usize;
    if chunk_type != RES_XML_START_ELEMENT_TYPE || size != chunk.len() {
        bail!("AXML 起始元素块头无效");
    }
    if header_size < 16 {
        bail!("AXML 起始元素头大小无效");
    }
    let header_size_usize = usize::from(header_size);
    let attribute_ext_end = header_size_usize
        .checked_add(20)
        .context("AXML 起始元素偏移溢出")?;
    if attribute_ext_end > chunk.len() {
        bail!("AXML 起始元素缺少属性区");
    }
    let line_number = read_u32(chunk, 8)?;
    let comment = read_u32(chunk, 12)?;
    let namespace_uri = read_u32(chunk, header_size_usize)?;
    let name = read_u32(chunk, header_size_usize + 4)?;
    let attribute_start = read_u16(chunk, header_size_usize + 8)?;
    let attribute_size = read_u16(chunk, header_size_usize + 10)?;
    let attribute_count = read_u16(chunk, header_size_usize + 12)?;
    let id_index = read_u16(chunk, header_size_usize + 14)?;
    let class_index = read_u16(chunk, header_size_usize + 16)?;
    let style_index = read_u16(chunk, header_size_usize + 18)?;
    if attribute_start < 20 || attribute_size < 20 {
        bail!("AXML 元素属性布局无效");
    }
    let attributes_start = header_size_usize
        .checked_add(usize::from(attribute_start))
        .context("AXML 元素属性偏移溢出")?;
    let attributes_bytes = usize::from(attribute_count)
        .checked_mul(usize::from(attribute_size))
        .context("AXML 元素属性区溢出")?;
    let attributes_end = attributes_start
        .checked_add(attributes_bytes)
        .context("AXML 元素属性区溢出")?;
    if attributes_end > chunk.len() {
        bail!("AXML 元素属性区越界");
    }
    let node_extra = chunk[16..header_size_usize].to_vec();
    let attribute_padding = chunk[header_size_usize + 20..attributes_start].to_vec();
    let trailing = chunk[attributes_end..].to_vec();
    let mut attributes = Vec::with_capacity(usize::from(attribute_count));
    for index in 0..usize::from(attribute_count) {
        let offset = attributes_start + index * usize::from(attribute_size);
        let namespace_uri = read_u32(chunk, offset)?;
        let name = read_u32(chunk, offset + 4)?;
        let raw_value = read_u32(chunk, offset + 8)?;
        let value_size = read_u16(chunk, offset + 12)?;
        let res0 = *chunk.get(offset + 14).context("AXML 属性数据越界")?;
        let data_type = *chunk.get(offset + 15).context("AXML 属性数据越界")?;
        let data = read_u32(chunk, offset + 16)?;
        let extra = chunk[offset + 20..offset + usize::from(attribute_size)].to_vec();
        attributes.push(Attribute {
            namespace_uri,
            name,
            raw_value,
            value_size,
            res0,
            data_type,
            data,
            extra,
        });
    }
    Ok(StartElement {
        header_size,
        line_number,
        comment,
        namespace_uri,
        name,
        attribute_start,
        attribute_size,
        id_index,
        class_index,
        style_index,
        attributes,
        node_extra,
        attribute_padding,
        trailing,
    })
}

fn parse_end_element_name(chunk: &[u8]) -> Result<u32> {
    if chunk.len() < 8 {
        bail!("AXML 结束元素块过短");
    }
    let chunk_type = read_u16(chunk, 0)?;
    let header_size = read_u16(chunk, 2)?;
    let size = read_u32(chunk, 4)? as usize;
    if chunk_type != RES_XML_END_ELEMENT_TYPE || size != chunk.len() {
        bail!("AXML 结束元素块头无效");
    }
    if header_size < 16 {
        bail!("AXML 结束元素头大小无效");
    }
    let extension = chunk
        .get(usize::from(header_size)..)
        .context("AXML 结束元素缺少命名空间区")?;
    if extension.len() < 8 {
        bail!("AXML 结束元素缺少命名空间区");
    }
    read_u32(extension, 4)
}

fn adjust_special_index(index: u16, removed: &[bool]) -> u16 {
    if index == 0 {
        return 0;
    }
    let position = usize::from(index - 1);
    if position >= removed.len() || removed[position] {
        return 0;
    }
    let shift = removed[..position].iter().filter(|item| **item).count();
    u16::try_from(usize::from(index) - shift).unwrap_or(0)
}

enum Part {
    StringPool,
    ResourceMap,
    ApplicationStart,
    MetaDataSlot,
    Raw(Vec<u8>),
}

#[derive(Debug, Clone, Copy)]
struct MetaLayout {
    namespace_uri: u32,
    element_name: u32,
    attribute_name: u32,
    attribute_value: u32,
}

/// 追加 meta-data 时的值类型：字符串写入 typed string，整数写入 TYPE_INT_DEC。
#[derive(Debug, Clone, Copy)]
pub(crate) enum MetaDataValue<'a> {
    Text(&'a str),
    Integer(u32),
}

#[derive(Debug, Clone, Copy)]
enum PendingMetaValue {
    String(u32),
    Integer(u32),
}

#[derive(Debug, Clone, Copy)]
struct PendingMeta {
    name: u32,
    value: PendingMetaValue,
}

struct ChunkInfo {
    chunk_type: u16,
    header_size: u16,
    offset: usize,
    size: usize,
}

/// 已解析的二进制 AndroidManifest.xml；修改在内存中完成，序列化时只重建受影响块。
pub(crate) struct AxmlDocument {
    original: Vec<u8>,
    root_header_size: u16,
    root_extra: Vec<u8>,
    string_pool: StringPool,
    resource_map: Option<ResourceMap>,
    application: StartElement,
    application_raw: Vec<u8>,
    uses_sdk: Option<StartElement>,
    application_meta_chunks: Vec<Vec<u8>>,
    parts: Vec<Part>,
    pending_meta: Vec<PendingMeta>,
    meta_layout: Option<MetaLayout>,
    application_dirty: bool,
    dirty: bool,
    android_namespace_declared: bool,
}

impl AxmlDocument {
    pub(crate) fn parse(bytes: &[u8]) -> Result<Self> {
        if bytes.len() < 8 {
            bail!("AndroidManifest.xml 过短，不是有效的二进制 XML");
        }
        let root_type = read_u16(bytes, 0)?;
        let root_header_size = read_u16(bytes, 2)?;
        let root_size = read_u32(bytes, 4)? as usize;
        if root_type != RES_XML_TYPE {
            bail!("AndroidManifest.xml 根块类型无效: 0x{root_type:04x}");
        }
        if root_header_size < 8 || root_size != bytes.len() {
            bail!("AndroidManifest.xml 根块大小无效");
        }
        let root_header_size_usize = usize::from(root_header_size);
        if root_header_size_usize > bytes.len() {
            bail!("AndroidManifest.xml 根块头越界");
        }
        let root_extra = bytes[8..root_header_size_usize].to_vec();

        // 第一遍只切分并校验块头，先定位字符串池与资源映射，避免元素顺序影响字符串解析。
        let mut chunk_infos = Vec::new();
        let mut offset = root_header_size_usize;
        while offset < bytes.len() {
            if bytes.len() - offset < 8 {
                bail!("AndroidManifest.xml 存在不完整的块头");
            }
            let chunk_type = read_u16(bytes, offset)?;
            let header_size = read_u16(bytes, offset + 2)?;
            let size = read_u32(bytes, offset + 4)? as usize;
            if header_size < 8 || size < usize::from(header_size) {
                bail!("AndroidManifest.xml 块头非法: type=0x{chunk_type:04x}");
            }
            let end = offset
                .checked_add(size)
                .context("AndroidManifest.xml 块偏移溢出")?;
            if end > bytes.len() {
                bail!("AndroidManifest.xml 块越界: type=0x{chunk_type:04x}");
            }
            chunk_infos.push(ChunkInfo {
                chunk_type,
                header_size,
                offset,
                size,
            });
            offset = end;
        }

        let mut string_pool = None;
        let mut resource_map = None;
        for info in &chunk_infos {
            let chunk = &bytes[info.offset..info.offset + info.size];
            match info.chunk_type {
                RES_STRING_POOL_TYPE => {
                    if string_pool.is_some() {
                        bail!("AndroidManifest.xml 存在多个字符串池");
                    }
                    string_pool = Some(StringPool::parse(chunk.to_vec())?);
                }
                RES_XML_RESOURCE_MAP_TYPE => {
                    if resource_map.is_some() {
                        bail!("AndroidManifest.xml 存在多个资源映射块");
                    }
                    resource_map = Some(ResourceMap::parse(chunk.to_vec())?);
                }
                _ => {}
            }
        }
        let string_pool = string_pool.context("AndroidManifest.xml 缺少字符串池")?;
        if resource_map
            .as_ref()
            .is_some_and(|map| map.entries.len() > string_pool.count())
        {
            bail!("AndroidManifest.xml 资源映射条目数超过字符串数量");
        }

        // 第二遍按原顺序记录块；只标记字符串池、资源映射、application 起始块与插入点。
        let mut parts = Vec::new();
        let mut stack: Vec<String> = Vec::new();
        let mut application: Option<StartElement> = None;
        let mut application_raw: Option<Vec<u8>> = None;
        let mut application_end_seen = false;
        let mut root_seen = false;
        let mut uses_sdk: Option<StartElement> = None;
        let mut application_meta_chunks = Vec::new();
        let mut android_namespace_declared = false;

        for info in &chunk_infos {
            let chunk = &bytes[info.offset..info.offset + info.size];
            match info.chunk_type {
                RES_STRING_POOL_TYPE => parts.push(Part::StringPool),
                RES_XML_RESOURCE_MAP_TYPE => parts.push(Part::ResourceMap),
                RES_XML_START_NAMESPACE_TYPE => {
                    if info.header_size < 16 {
                        bail!("AndroidManifest.xml 命名空间块头大小无效");
                    }
                    let extension = chunk
                        .get(usize::from(info.header_size)..)
                        .context("AndroidManifest.xml 命名空间块结构无效")?;
                    if extension.len() < 8 {
                        bail!("AndroidManifest.xml 命名空间块结构无效");
                    }
                    let uri = read_u32(extension, 4)?;
                    if string_pool.try_string(uri) == Some(ANDROID_NAMESPACE) {
                        android_namespace_declared = true;
                    }
                    parts.push(Part::Raw(chunk.to_vec()));
                }
                RES_XML_START_ELEMENT_TYPE => {
                    let element = parse_start_element(chunk)?;
                    let name = string_pool.string(element.name)?.to_string();
                    if stack.is_empty() {
                        if root_seen {
                            bail!("AndroidManifest.xml 存在多个根元素");
                        }
                        root_seen = true;
                        if name != "manifest" {
                            bail!("AndroidManifest.xml 根元素不是 manifest，实际为 {name}");
                        }
                    }
                    if name == "application" {
                        if !stack_is(&stack, &["manifest"]) {
                            bail!("AndroidManifest.xml 的 application 元素不在 manifest 直属层级");
                        }
                        if application.is_some() {
                            bail!("AndroidManifest.xml 存在多个 application");
                        }
                        parts.push(Part::ApplicationStart);
                        application = Some(element);
                        application_raw = Some(chunk.to_vec());
                    } else {
                        if stack_is(&stack, &["manifest"]) && name == "uses-sdk" {
                            if uses_sdk.is_some() {
                                bail!("AndroidManifest.xml 存在多个 uses-sdk");
                            }
                            uses_sdk = Some(element);
                        }
                        if stack_is(&stack, &["manifest", "application"]) && name == "meta-data" {
                            application_meta_chunks.push(chunk.to_vec());
                        }
                        parts.push(Part::Raw(chunk.to_vec()));
                    }
                    stack.push(name);
                }
                RES_XML_END_ELEMENT_TYPE => {
                    let name_index = parse_end_element_name(chunk)?;
                    let name = string_pool.string(name_index)?.to_string();
                    let Some(open_name) = stack.pop() else {
                        bail!("AndroidManifest.xml 标签嵌套无效");
                    };
                    if open_name != name {
                        bail!(
                            "AndroidManifest.xml 标签嵌套无效: 期望 </{open_name}>，实际 </{name}>"
                        );
                    }
                    if name == "application" {
                        if !stack_is(&stack, &["manifest"]) {
                            bail!(
                                "AndroidManifest.xml 的 application 标签未在 manifest 直属层级关闭"
                            );
                        }
                        application_end_seen = true;
                        parts.push(Part::MetaDataSlot);
                        parts.push(Part::Raw(chunk.to_vec()));
                    } else {
                        parts.push(Part::Raw(chunk.to_vec()));
                    }
                }
                _ => parts.push(Part::Raw(chunk.to_vec())),
            }
        }

        if !stack.is_empty() {
            bail!("AndroidManifest.xml 标签未正常结束");
        }
        if !root_seen {
            bail!("AndroidManifest.xml 缺少 manifest 根元素");
        }
        let Some(application) = application else {
            bail!("AndroidManifest.xml 中未找到 <application> 标签");
        };
        let Some(application_raw) = application_raw else {
            bail!("AndroidManifest.xml 中未找到 <application> 标签");
        };
        if !application_end_seen {
            bail!("AndroidManifest.xml 的 <application> 标签未正常关闭");
        }
        Ok(Self {
            original: bytes.to_vec(),
            root_header_size,
            root_extra,
            string_pool,
            resource_map,
            application,
            application_raw,
            uses_sdk,
            application_meta_chunks,
            parts,
            pending_meta: Vec::new(),
            meta_layout: None,
            application_dirty: false,
            dirty: false,
            android_namespace_declared,
        })
    }

    fn attribute_matches(&self, attribute: &Attribute, local_name: &str, resource_id: u32) -> bool {
        if self.string_pool.try_string(attribute.namespace_uri) != Some(ANDROID_NAMESPACE) {
            return false;
        }
        match self
            .resource_map
            .as_ref()
            .and_then(|map| map.entry(attribute.name))
        {
            Some(mapped) if mapped != 0 => mapped == resource_id,
            _ => self.string_pool.try_string(attribute.name) == Some(local_name),
        }
    }

    fn attribute_indices(
        &self,
        element: &StartElement,
        local_name: &str,
        resource_id: u32,
    ) -> Vec<usize> {
        element
            .attributes
            .iter()
            .enumerate()
            .filter(|(_, attribute)| self.attribute_matches(attribute, local_name, resource_id))
            .map(|(index, _)| index)
            .collect()
    }

    fn unique_element_attribute<'a>(
        &'a self,
        element: &'a StartElement,
        local_name: &str,
        resource_id: u32,
    ) -> Result<Option<&'a Attribute>> {
        let indices = self.attribute_indices(element, local_name, resource_id);
        if indices.len() > 1 {
            bail!("元素存在重复的 android:{local_name} 属性");
        }
        Ok(indices
            .first()
            .and_then(|index| element.attributes.get(*index)))
    }

    fn typed_string(&self, attribute: &Attribute) -> Result<Option<String>> {
        if attribute.data_type != TYPE_STRING {
            return Ok(None);
        }
        let value = self
            .string_pool
            .string(attribute.data)
            .context("AXML 字符串类型属性的索引无效")?;
        Ok(Some(value.to_string()))
    }

    fn raw_string(&self, attribute: &Attribute) -> Result<Option<String>> {
        if attribute.raw_value == NO_INDEX {
            return Ok(None);
        }
        let value = self
            .string_pool
            .string(attribute.raw_value)
            .context("AXML 原始字符串属性的索引无效")?;
        Ok(Some(value.to_string()))
    }

    /// 读取 application 的原始 `android:name`；非字符串类型时安全失败。
    pub(crate) fn read_application_name(&self) -> Result<Option<String>> {
        let Some(attribute) =
            self.unique_element_attribute(&self.application, "name", ATTR_NAME)?
        else {
            return Ok(None);
        };
        if attribute.data_type != TYPE_STRING {
            bail!("application 的 android:name 不是字符串类型，无法安全识别原始 Application");
        }
        self.typed_string(attribute)
    }

    /// 读取 application 的原始 `android:appComponentFactory`；非字符串类型时安全失败。
    pub(crate) fn read_application_component_factory(&self) -> Result<Option<String>> {
        let Some(attribute) = self.unique_element_attribute(
            &self.application,
            "appComponentFactory",
            ATTR_APP_COMPONENT_FACTORY,
        )?
        else {
            return Ok(None);
        };
        if attribute.data_type != TYPE_STRING {
            bail!("application 的 android:appComponentFactory 不是字符串类型，无法安全保留原始组件工厂");
        }
        self.typed_string(attribute)
    }

    /// 读取 `android:extractNativeLibs`；缺失或无法解析时返回 `None`，交由调用方保留原策略。
    pub(crate) fn read_extract_native_libs(&self) -> Result<Option<bool>> {
        let Some(attribute) = self.unique_element_attribute(
            &self.application,
            "extractNativeLibs",
            ATTR_EXTRACT_NATIVE_LIBS,
        )?
        else {
            return Ok(None);
        };
        match attribute.data_type {
            TYPE_INT_BOOLEAN => Ok(Some(attribute.data != 0)),
            TYPE_STRING => {
                let value = self
                    .string_pool
                    .string(attribute.data)
                    .context("读取 extractNativeLibs 字符串值失败")?;
                match value {
                    "true" => Ok(Some(true)),
                    "false" => Ok(Some(false)),
                    other => {
                        log::warn!("无法解析 extractNativeLibs 值 {other}，将保留原打包策略");
                        Ok(None)
                    }
                }
            }
            _ => {
                if let Some(raw) = self.raw_string(attribute)? {
                    match raw.as_str() {
                        "true" => return Ok(Some(true)),
                        "false" => return Ok(Some(false)),
                        other => {
                            log::warn!("无法解析 extractNativeLibs 值 {other}，将保留原打包策略");
                            return Ok(None);
                        }
                    }
                }
                log::warn!(
                    "无法解析 extractNativeLibs 类型 0x{:02x}，将保留原打包策略",
                    attribute.data_type
                );
                Ok(None)
            }
        }
    }

    /// 读取 manifest 直属 `uses-sdk` 的 `android:minSdkVersion` 数值。
    pub(crate) fn read_min_sdk_version(&self) -> Result<Option<u32>> {
        let Some(uses_sdk) = self.uses_sdk.as_ref() else {
            return Ok(None);
        };
        let Some(attribute) =
            self.unique_element_attribute(uses_sdk, "minSdkVersion", ATTR_MIN_SDK_VERSION)?
        else {
            return Ok(None);
        };
        match attribute.data_type {
            TYPE_INT_DEC | TYPE_INT_HEX => Ok(Some(attribute.data)),
            TYPE_STRING => {
                let value = self
                    .string_pool
                    .string(attribute.data)
                    .context("读取 minSdkVersion 字符串值失败")?;
                match value.parse::<u32>() {
                    Ok(api) => Ok(Some(api)),
                    Err(_) => {
                        log::warn!("minSdkVersion 为预览版代号 {value}，不按数值处理");
                        Ok(None)
                    }
                }
            }
            other => bail!("uses-sdk 的 android:minSdkVersion 类型不受支持: 0x{other:02x}"),
        }
    }

    /// 与既有文本清单 `ensure_available` 语义一致：只检查 application 直属 meta-data 名称。
    pub(crate) fn ensure_reserved_meta_available(&self, reserved: &[&str]) -> Result<()> {
        for chunk in &self.application_meta_chunks {
            let element = parse_start_element(chunk)?;
            let indices = self.attribute_indices(&element, "name", ATTR_NAME);
            if indices.len() > 1 {
                bail!("Manifest 元数据名称属性重复");
            }
            let Some(index) = indices.first().copied() else {
                continue;
            };
            let attribute = element
                .attributes
                .get(index)
                .context("Manifest 元数据名称属性缺失")?;
            let decoded = match self.typed_string(attribute)? {
                Some(value) => Some(value),
                None => self.raw_string(attribute)?,
            };
            let Some(name) = decoded else {
                continue;
            };
            if reserved.contains(&name.as_str()) {
                bail!("原 APK 已占用运行资源保留字段 {name}，无法安全加固");
            }
        }
        Ok(())
    }

    fn ensure_android_namespace_index(&self) -> Result<u32> {
        if !self.android_namespace_declared {
            bail!("AndroidManifest.xml 未声明 android 命名空间，无法写入加固属性");
        }
        self.string_pool
            .find_string(ANDROID_NAMESPACE)
            .context("AndroidManifest.xml 缺少 android 命名空间 URI，无法写入加固属性")
    }

    fn ensure_value_string(&mut self, value: &str) -> Result<u32> {
        if let Some(index) = self.string_pool.find_string(value) {
            return Ok(index);
        }
        self.string_pool.append(value)
    }

    fn ensure_attribute_name_index(&mut self, local_name: &str, resource_id: u32) -> Result<u32> {
        let count = u32::try_from(self.string_pool.count())
            .context("AndroidManifest.xml 字符串数量超出 u32 范围")?;
        for index in 0..count {
            if self.resource_map.as_ref().and_then(|map| map.entry(index)) == Some(resource_id)
                && self.string_pool.try_string(index) == Some(local_name)
            {
                return Ok(index);
            }
        }
        let index = self.string_pool.append(local_name)?;
        self.extend_resource_map(index, resource_id)?;
        Ok(index)
    }

    fn extend_resource_map(&mut self, index: u32, resource_id: u32) -> Result<()> {
        if self.resource_map.is_none() {
            self.resource_map = Some(ResourceMap {
                raw: Vec::new(),
                entries: Vec::new(),
                dirty: true,
            });
            let insert_at = self
                .parts
                .iter()
                .position(|part| matches!(part, Part::StringPool))
                .map(|position| position + 1)
                .context("AndroidManifest.xml 缺少字符串池块")?;
            self.parts.insert(insert_at, Part::ResourceMap);
        }
        let target = index as usize;
        let required = target.checked_add(1).context("资源映射索引溢出")?;
        let map = self
            .resource_map
            .as_mut()
            .context("AndroidManifest.xml 资源映射创建失败")?;
        if map.entries.len() < required {
            map.entries.resize(required, 0);
        }
        map.entries[target] = resource_id;
        map.dirty = true;
        Ok(())
    }

    /// 替换或新增 application 上的字符串属性；新增属性会按需扩展资源映射。
    pub(crate) fn set_application_string_attribute(
        &mut self,
        local_name: &str,
        resource_id: u32,
        value: &str,
    ) -> Result<()> {
        let indices = self.attribute_indices(&self.application, local_name, resource_id);
        if indices.len() > 1 {
            bail!("application 存在重复的 android:{local_name} 属性");
        }
        match indices.first().copied() {
            Some(index) => {
                let value_index = self.ensure_value_string(value)?;
                let attribute = self
                    .application
                    .attributes
                    .get_mut(index)
                    .context("application 属性缺失")?;
                attribute.raw_value = value_index;
                attribute.value_size = 8;
                attribute.res0 = 0;
                attribute.data_type = TYPE_STRING;
                attribute.data = value_index;
            }
            None => {
                let namespace_index = self.ensure_android_namespace_index()?;
                let name_index = self.ensure_attribute_name_index(local_name, resource_id)?;
                let value_index = self.ensure_value_string(value)?;
                if self.application.attributes.len() >= usize::from(u16::MAX) {
                    bail!("application 属性数量超过 AXML 上限");
                }
                self.application.attributes.push(Attribute {
                    namespace_uri: namespace_index,
                    name: name_index,
                    raw_value: value_index,
                    value_size: 8,
                    res0: 0,
                    data_type: TYPE_STRING,
                    data: value_index,
                    extra: Vec::new(),
                });
            }
        }
        self.application_dirty = true;
        self.dirty = true;
        Ok(())
    }

    /// 移除 application 上匹配的 android 属性，并同步修正 id/class/style 的 1-based 索引。
    pub(crate) fn remove_application_attribute(
        &mut self,
        local_name: &str,
        resource_id: u32,
    ) -> Result<()> {
        let indices = self.attribute_indices(&self.application, local_name, resource_id);
        if indices.is_empty() {
            return Ok(());
        }
        let mut removed = vec![false; self.application.attributes.len()];
        for index in indices {
            if let Some(slot) = removed.get_mut(index) {
                *slot = true;
            }
        }
        self.application.id_index = adjust_special_index(self.application.id_index, &removed);
        self.application.class_index = adjust_special_index(self.application.class_index, &removed);
        self.application.style_index = adjust_special_index(self.application.style_index, &removed);
        let attributes = std::mem::take(&mut self.application.attributes);
        self.application.attributes = attributes
            .into_iter()
            .zip(removed.iter())
            .filter_map(|(attribute, removed)| (!*removed).then_some(attribute))
            .collect();
        self.application_dirty = true;
        self.dirty = true;
        Ok(())
    }

    /// 在 application 子元素末尾追加一组 meta-data 字符串键值；写入值均为 typed string。
    pub(crate) fn append_meta_data(&mut self, entries: &[(&str, &str)]) -> Result<()> {
        let values: Vec<(&str, MetaDataValue<'_>)> = entries
            .iter()
            .map(|&(name, value)| (name, MetaDataValue::Text(value)))
            .collect();
        self.append_meta_data_values(&values)
    }

    /// 追加带类型的 meta-data：字符串写入 typed string，整数写入 TYPE_INT_DEC。
    pub(crate) fn append_meta_data_values(
        &mut self,
        entries: &[(&str, MetaDataValue<'_>)],
    ) -> Result<()> {
        if entries.is_empty() {
            return Ok(());
        }
        if self.meta_layout.is_none() {
            let layout = MetaLayout {
                namespace_uri: self.ensure_android_namespace_index()?,
                element_name: self.ensure_value_string("meta-data")?,
                attribute_name: self.ensure_attribute_name_index("name", ATTR_NAME)?,
                attribute_value: self.ensure_attribute_name_index("value", ATTR_VALUE)?,
            };
            self.meta_layout = Some(layout);
        }
        for &(name, value) in entries {
            let name_index = self.ensure_value_string(name)?;
            let pending_value = match value {
                MetaDataValue::Text(text) => {
                    PendingMetaValue::String(self.ensure_value_string(text)?)
                }
                MetaDataValue::Integer(integer) => PendingMetaValue::Integer(integer),
            };
            self.pending_meta.push(PendingMeta {
                name: name_index,
                value: pending_value,
            });
        }
        self.dirty = true;
        Ok(())
    }

    fn serialize_meta_data(&self) -> Result<Vec<u8>> {
        let Some(layout) = self.meta_layout else {
            return Ok(Vec::new());
        };
        if self.pending_meta.is_empty() {
            return Ok(Vec::new());
        }
        let line_number = self.application.line_number;
        let mut out = Vec::with_capacity(self.pending_meta.len() * 100);
        for pending in &self.pending_meta {
            out.extend_from_slice(&serialize_meta_data_start(
                layout,
                line_number,
                pending.name,
                pending.value,
            ));
            out.extend_from_slice(&serialize_meta_data_end(layout.element_name, line_number));
        }
        Ok(out)
    }

    /// 序列化改写后的二进制清单；未发生修改时原样返回输入字节。
    pub(crate) fn to_bytes(&self) -> Result<Vec<u8>> {
        if !self.dirty {
            return Ok(self.original.clone());
        }
        let meta_bytes = self.serialize_meta_data()?;
        let mut body = Vec::new();
        for part in &self.parts {
            match part {
                Part::StringPool => body.extend_from_slice(&self.string_pool.serialize()?),
                Part::ResourceMap => {
                    let map = self
                        .resource_map
                        .as_ref()
                        .context("AndroidManifest.xml 缺少资源映射块")?;
                    body.extend_from_slice(&map.serialize()?);
                }
                Part::ApplicationStart => {
                    if self.application_dirty {
                        body.extend_from_slice(&self.application.serialize()?);
                    } else {
                        body.extend_from_slice(&self.application_raw);
                    }
                }
                Part::MetaDataSlot => body.extend_from_slice(&meta_bytes),
                Part::Raw(raw) => body.extend_from_slice(raw),
            }
        }
        let root_header_size = usize::from(self.root_header_size);
        let total = root_header_size
            .checked_add(body.len())
            .context("AndroidManifest.xml 大小溢出")?;
        let total_field = u32::try_from(total).context("AndroidManifest.xml 超过 4GiB 上限")?;
        let mut out = Vec::with_capacity(total);
        out.extend_from_slice(&RES_XML_TYPE.to_le_bytes());
        out.extend_from_slice(&self.root_header_size.to_le_bytes());
        out.extend_from_slice(&total_field.to_le_bytes());
        out.extend_from_slice(&self.root_extra);
        out.extend_from_slice(&body);
        debug_assert_eq!(out.len(), total);
        Ok(out)
    }
}

fn serialize_meta_data_start(
    layout: MetaLayout,
    line_number: u32,
    name_index: u32,
    value: PendingMetaValue,
) -> Vec<u8> {
    let value_attribute = match value {
        PendingMetaValue::String(index) => Attribute {
            namespace_uri: layout.namespace_uri,
            name: layout.attribute_value,
            raw_value: index,
            value_size: 8,
            res0: 0,
            data_type: TYPE_STRING,
            data: index,
            extra: Vec::new(),
        },
        PendingMetaValue::Integer(integer) => Attribute {
            namespace_uri: layout.namespace_uri,
            name: layout.attribute_value,
            raw_value: NO_INDEX,
            value_size: 8,
            res0: 0,
            data_type: TYPE_INT_DEC,
            data: integer,
            extra: Vec::new(),
        },
    };
    let attributes = [
        Attribute {
            namespace_uri: layout.namespace_uri,
            name: layout.attribute_name,
            raw_value: name_index,
            value_size: 8,
            res0: 0,
            data_type: TYPE_STRING,
            data: name_index,
            extra: Vec::new(),
        },
        value_attribute,
    ];
    let size = 16 + 20 + 20 * attributes.len();
    let mut out = Vec::with_capacity(size);
    out.extend_from_slice(&RES_XML_START_ELEMENT_TYPE.to_le_bytes());
    out.extend_from_slice(&16u16.to_le_bytes());
    out.extend_from_slice(&(size as u32).to_le_bytes());
    out.extend_from_slice(&line_number.to_le_bytes());
    out.extend_from_slice(&NO_INDEX.to_le_bytes());
    out.extend_from_slice(&NO_INDEX.to_le_bytes());
    out.extend_from_slice(&layout.element_name.to_le_bytes());
    out.extend_from_slice(&20u16.to_le_bytes());
    out.extend_from_slice(&20u16.to_le_bytes());
    out.extend_from_slice(&(attributes.len() as u16).to_le_bytes());
    out.extend_from_slice(&0u16.to_le_bytes());
    out.extend_from_slice(&0u16.to_le_bytes());
    out.extend_from_slice(&0u16.to_le_bytes());
    for attribute in &attributes {
        out.extend_from_slice(&attribute.serialize(20));
    }
    out
}

fn serialize_meta_data_end(name_index: u32, line_number: u32) -> Vec<u8> {
    let mut out = Vec::with_capacity(24);
    out.extend_from_slice(&RES_XML_END_ELEMENT_TYPE.to_le_bytes());
    out.extend_from_slice(&16u16.to_le_bytes());
    out.extend_from_slice(&24u32.to_le_bytes());
    out.extend_from_slice(&line_number.to_le_bytes());
    out.extend_from_slice(&NO_INDEX.to_le_bytes());
    out.extend_from_slice(&NO_INDEX.to_le_bytes());
    out.extend_from_slice(&name_index.to_le_bytes());
    out
}

#[cfg(test)]
pub(crate) mod test_support {
    //! 测试用最小 AXML 构造器：按二进制格式手工生成夹具，不依赖真实 APK。
    #![allow(dead_code)]

    use super::{
        parse_start_element, AxmlDocument, ANDROID_NAMESPACE, ATTR_NAME, ATTR_VALUE, NO_INDEX,
        RES_STRING_POOL_TYPE, RES_XML_END_ELEMENT_TYPE, RES_XML_RESOURCE_MAP_TYPE,
        RES_XML_START_ELEMENT_TYPE, RES_XML_START_NAMESPACE_TYPE, RES_XML_TYPE,
        STRING_POOL_SORTED_FLAG, STRING_POOL_UTF8_FLAG, TYPE_INT_BOOLEAN, TYPE_INT_DEC,
        TYPE_INT_HEX, TYPE_STRING,
    };

    const TYPE_REFERENCE: u8 = 0x01;
    const RES_XML_END_NAMESPACE_TYPE: u16 = 0x0101;

    #[derive(Debug, Clone)]
    pub(crate) enum TestValue {
        String(String),
        Boolean(bool),
        Int(u32),
        Reference(u32),
        None,
    }

    #[derive(Debug, Clone)]
    pub(crate) struct TestAttribute {
        namespace: Option<&'static str>,
        name: String,
        resource_id: Option<u32>,
        raw_value: Option<String>,
        value: TestValue,
    }

    #[derive(Debug, Clone)]
    pub(crate) struct TestElement {
        pub(crate) name: String,
        pub(crate) attributes: Vec<TestAttribute>,
        pub(crate) children: Vec<TestElement>,
    }

    pub(crate) fn element(
        name: &str,
        attributes: Vec<TestAttribute>,
        children: Vec<TestElement>,
    ) -> TestElement {
        TestElement {
            name: name.to_string(),
            attributes,
            children,
        }
    }

    pub(crate) fn android_string(name: &str, resource_id: u32, value: &str) -> TestAttribute {
        TestAttribute {
            namespace: Some("android"),
            name: name.to_string(),
            resource_id: Some(resource_id),
            raw_value: Some(value.to_string()),
            value: TestValue::String(value.to_string()),
        }
    }

    pub(crate) fn android_boolean(name: &str, resource_id: u32, value: bool) -> TestAttribute {
        TestAttribute {
            namespace: Some("android"),
            name: name.to_string(),
            resource_id: Some(resource_id),
            raw_value: None,
            value: TestValue::Boolean(value),
        }
    }

    pub(crate) fn android_int(name: &str, resource_id: u32, value: u32) -> TestAttribute {
        TestAttribute {
            namespace: Some("android"),
            name: name.to_string(),
            resource_id: Some(resource_id),
            raw_value: None,
            value: TestValue::Int(value),
        }
    }

    pub(crate) fn android_reference(name: &str, resource_id: u32, value: u32) -> TestAttribute {
        TestAttribute {
            namespace: Some("android"),
            name: name.to_string(),
            resource_id: Some(resource_id),
            raw_value: None,
            value: TestValue::Reference(value),
        }
    }

    pub(crate) fn plain_string(name: &str, value: &str) -> TestAttribute {
        TestAttribute {
            namespace: None,
            name: name.to_string(),
            resource_id: None,
            raw_value: Some(value.to_string()),
            value: TestValue::String(value.to_string()),
        }
    }

    /// 构造 application 直属的字符串键值 meta-data 元素。
    pub(crate) fn meta_data(name: &str, value: &str) -> TestElement {
        element(
            "meta-data",
            vec![
                android_string("name", ATTR_NAME, name),
                android_string("value", ATTR_VALUE, value),
            ],
            vec![],
        )
    }

    pub(crate) struct TestManifest {
        utf8: bool,
        sorted_flag: bool,
        declare_android: bool,
        with_resource_map: bool,
        root: TestElement,
    }

    impl TestManifest {
        pub(crate) fn new(root: TestElement) -> Self {
            Self {
                utf8: false,
                sorted_flag: false,
                declare_android: true,
                with_resource_map: true,
                root,
            }
        }

        pub(crate) fn with_utf8(mut self, value: bool) -> Self {
            self.utf8 = value;
            self
        }

        pub(crate) fn with_sorted_flag(mut self, value: bool) -> Self {
            self.sorted_flag = value;
            self
        }

        pub(crate) fn with_android_namespace(mut self, value: bool) -> Self {
            self.declare_android = value;
            self
        }

        pub(crate) fn with_resource_map(mut self, value: bool) -> Self {
            self.with_resource_map = value;
            self
        }

        pub(crate) fn encode(&self) -> Vec<u8> {
            let mut registry = StringRegistry {
                strings: Vec::new(),
                resource_map: Vec::new(),
                with_resource_map: self.with_resource_map,
            };
            // 带资源 ID 的属性名必须先注册，保证资源映射始终对应对字符串池前缀。
            collect_mapped(&self.root, &mut registry);
            let (prefix_index, uri_index) = if self.declare_android {
                let prefix = registry.plain("android");
                let uri = registry.plain(ANDROID_NAMESPACE);
                (Some(prefix), Some(uri))
            } else {
                (None, None)
            };
            let elements = encode_element(&self.root, &mut registry, uri_index);
            let mut chunks = Vec::new();
            chunks.extend_from_slice(&encode_pool(&registry.strings, self.utf8, self.sorted_flag));
            if self.with_resource_map {
                chunks.extend_from_slice(&encode_resource_map(&registry.resource_map));
            }
            if let (Some(prefix), Some(uri)) = (prefix_index, uri_index) {
                chunks.extend_from_slice(&encode_namespace(
                    RES_XML_START_NAMESPACE_TYPE,
                    prefix,
                    uri,
                ));
            }
            chunks.extend_from_slice(&elements);
            if let (Some(prefix), Some(uri)) = (prefix_index, uri_index) {
                chunks.extend_from_slice(&encode_namespace(
                    RES_XML_END_NAMESPACE_TYPE,
                    prefix,
                    uri,
                ));
            }
            let total = 8 + chunks.len();
            let mut out = Vec::with_capacity(total);
            out.extend_from_slice(&RES_XML_TYPE.to_le_bytes());
            out.extend_from_slice(&8u16.to_le_bytes());
            out.extend_from_slice(&(total as u32).to_le_bytes());
            out.extend_from_slice(&chunks);
            out
        }

        pub(crate) fn write_to(&self, path: &std::path::Path) {
            std::fs::write(path, self.encode()).unwrap();
        }
    }

    /// 读取序列化后的清单中 application 直属 meta-data 的键值对，供跨模块测试断言。
    pub(crate) fn meta_pairs_from_bytes(bytes: &[u8]) -> Vec<(String, String)> {
        let document = AxmlDocument::parse(bytes).unwrap();
        document
            .application_meta_chunks
            .iter()
            .map(|chunk| {
                let element = parse_start_element(chunk).unwrap();
                let name_indices = document.attribute_indices(&element, "name", ATTR_NAME);
                let value_indices = document.attribute_indices(&element, "value", ATTR_VALUE);
                assert_eq!(name_indices.len(), 1, "meta-data 缺少 android:name");
                assert_eq!(value_indices.len(), 1, "meta-data 缺少 android:value");
                let name = document
                    .typed_string(&element.attributes[name_indices[0]])
                    .unwrap()
                    .unwrap();
                let value_attribute = &element.attributes[value_indices[0]];
                let value = match value_attribute.data_type {
                    TYPE_STRING => document
                        .typed_string(value_attribute)
                        .unwrap()
                        .unwrap(),
                    TYPE_INT_DEC => value_attribute.data.to_string(),
                    TYPE_INT_HEX => format!("0x{:x}", value_attribute.data),
                    other => panic!("不支持的 meta-data 值类型: 0x{other:02x}"),
                };
                (name, value)
            })
            .collect()
    }

    struct StringRegistry {
        strings: Vec<String>,
        resource_map: Vec<u32>,
        with_resource_map: bool,
    }

    impl StringRegistry {
        fn plain(&mut self, value: &str) -> u32 {
            if let Some(index) = self.strings.iter().position(|item| item == value) {
                return index as u32;
            }
            self.strings.push(value.to_string());
            (self.strings.len() - 1) as u32
        }

        fn mapped(&mut self, name: &str, resource_id: u32) -> u32 {
            if self.with_resource_map {
                for (index, value) in self.strings.iter().enumerate() {
                    if value == name
                        && index < self.resource_map.len()
                        && self.resource_map[index] == resource_id
                    {
                        return index as u32;
                    }
                }
                let index = self.strings.len();
                self.strings.push(name.to_string());
                assert_eq!(self.resource_map.len(), index);
                self.resource_map.push(resource_id);
                index as u32
            } else {
                self.plain(name)
            }
        }
    }

    fn collect_mapped(element: &TestElement, registry: &mut StringRegistry) {
        for attribute in &element.attributes {
            if let Some(resource_id) = attribute.resource_id {
                registry.mapped(&attribute.name, resource_id);
            }
        }
        for child in &element.children {
            collect_mapped(child, registry);
        }
    }

    fn encode_element(
        element: &TestElement,
        registry: &mut StringRegistry,
        uri_index: Option<u32>,
    ) -> Vec<u8> {
        let name_index = registry.plain(&element.name);
        let mut attributes = Vec::new();
        for attribute in &element.attributes {
            let namespace_uri = match attribute.namespace {
                Some("android") => {
                    uri_index.expect("测试构造器只有在声明 android 命名空间后才能写 android 属性")
                }
                Some(_) => panic!("测试构造器只支持 android 命名空间"),
                None => NO_INDEX,
            };
            let attribute_name = match attribute.resource_id {
                Some(resource_id) => registry.mapped(&attribute.name, resource_id),
                None => registry.plain(&attribute.name),
            };
            let raw_value = attribute
                .raw_value
                .as_deref()
                .map(|value| registry.plain(value))
                .unwrap_or(NO_INDEX);
            let (data_type, data) = match &attribute.value {
                TestValue::String(value) => (TYPE_STRING, registry.plain(value)),
                TestValue::Boolean(value) => (TYPE_INT_BOOLEAN, if *value { u32::MAX } else { 0 }),
                TestValue::Int(value) => (TYPE_INT_DEC, *value),
                TestValue::Reference(value) => (TYPE_REFERENCE, *value),
                TestValue::None => (0x00, 0),
            };
            attributes.push((namespace_uri, attribute_name, raw_value, data_type, data));
        }
        let size = 16 + 20 + 20 * attributes.len();
        let mut out = Vec::with_capacity(size);
        out.extend_from_slice(&RES_XML_START_ELEMENT_TYPE.to_le_bytes());
        out.extend_from_slice(&16u16.to_le_bytes());
        out.extend_from_slice(&(size as u32).to_le_bytes());
        out.extend_from_slice(&1u32.to_le_bytes());
        out.extend_from_slice(&NO_INDEX.to_le_bytes());
        out.extend_from_slice(&NO_INDEX.to_le_bytes());
        out.extend_from_slice(&name_index.to_le_bytes());
        out.extend_from_slice(&20u16.to_le_bytes());
        out.extend_from_slice(&20u16.to_le_bytes());
        out.extend_from_slice(&(attributes.len() as u16).to_le_bytes());
        out.extend_from_slice(&0u16.to_le_bytes());
        out.extend_from_slice(&0u16.to_le_bytes());
        out.extend_from_slice(&0u16.to_le_bytes());
        for (namespace_uri, name, raw_value, data_type, data) in attributes {
            out.extend_from_slice(&namespace_uri.to_le_bytes());
            out.extend_from_slice(&name.to_le_bytes());
            out.extend_from_slice(&raw_value.to_le_bytes());
            out.extend_from_slice(&8u16.to_le_bytes());
            out.push(0);
            out.push(data_type);
            out.extend_from_slice(&data.to_le_bytes());
        }
        for child in &element.children {
            out.extend_from_slice(&encode_element(child, registry, uri_index));
        }
        out.extend_from_slice(&RES_XML_END_ELEMENT_TYPE.to_le_bytes());
        out.extend_from_slice(&16u16.to_le_bytes());
        out.extend_from_slice(&24u32.to_le_bytes());
        out.extend_from_slice(&1u32.to_le_bytes());
        out.extend_from_slice(&NO_INDEX.to_le_bytes());
        out.extend_from_slice(&NO_INDEX.to_le_bytes());
        out.extend_from_slice(&name_index.to_le_bytes());
        out
    }

    fn push_utf8_length(out: &mut Vec<u8>, length: usize) {
        if length > 0x7f {
            out.push(0x80 | ((length >> 8) as u8));
            out.push((length & 0xff) as u8);
        } else {
            out.push(length as u8);
        }
    }

    fn encode_pool(strings: &[String], utf8: bool, sorted: bool) -> Vec<u8> {
        let mut offsets = Vec::with_capacity(strings.len());
        let mut data = Vec::new();
        for value in strings {
            offsets.push(data.len() as u32);
            if utf8 {
                let bytes = value.as_bytes();
                let utf16_length = value.encode_utf16().count();
                push_utf8_length(&mut data, utf16_length);
                push_utf8_length(&mut data, bytes.len());
                data.extend_from_slice(bytes);
                data.push(0);
            } else {
                let units: Vec<u16> = value.encode_utf16().collect();
                if units.len() > 0x7fff {
                    data.extend_from_slice(&(0x8000 | ((units.len() >> 16) as u16)).to_le_bytes());
                    data.extend_from_slice(&((units.len() & 0xffff) as u16).to_le_bytes());
                } else {
                    data.extend_from_slice(&(units.len() as u16).to_le_bytes());
                }
                for unit in units {
                    data.extend_from_slice(&unit.to_le_bytes());
                }
                data.extend_from_slice(&0u16.to_le_bytes());
            }
        }
        while data.len() % 4 != 0 {
            data.push(0);
        }
        let strings_start = 28 + 4 * strings.len();
        let size = strings_start + data.len();
        let flags = (if utf8 { STRING_POOL_UTF8_FLAG } else { 0 })
            | (if sorted { STRING_POOL_SORTED_FLAG } else { 0 });
        let mut out = Vec::with_capacity(size);
        out.extend_from_slice(&RES_STRING_POOL_TYPE.to_le_bytes());
        out.extend_from_slice(&28u16.to_le_bytes());
        out.extend_from_slice(&(size as u32).to_le_bytes());
        out.extend_from_slice(&(strings.len() as u32).to_le_bytes());
        out.extend_from_slice(&0u32.to_le_bytes());
        out.extend_from_slice(&flags.to_le_bytes());
        out.extend_from_slice(&(strings_start as u32).to_le_bytes());
        out.extend_from_slice(&0u32.to_le_bytes());
        for offset in offsets {
            out.extend_from_slice(&offset.to_le_bytes());
        }
        out.extend_from_slice(&data);
        out
    }

    fn encode_resource_map(entries: &[u32]) -> Vec<u8> {
        let mut out = Vec::with_capacity(8 + 4 * entries.len());
        out.extend_from_slice(&RES_XML_RESOURCE_MAP_TYPE.to_le_bytes());
        out.extend_from_slice(&8u16.to_le_bytes());
        out.extend_from_slice(&((8 + 4 * entries.len()) as u32).to_le_bytes());
        for entry in entries {
            out.extend_from_slice(&entry.to_le_bytes());
        }
        out
    }

    fn encode_namespace(chunk_type: u16, prefix: u32, uri: u32) -> Vec<u8> {
        let mut out = Vec::with_capacity(24);
        out.extend_from_slice(&chunk_type.to_le_bytes());
        out.extend_from_slice(&16u16.to_le_bytes());
        out.extend_from_slice(&24u32.to_le_bytes());
        out.extend_from_slice(&1u32.to_le_bytes());
        out.extend_from_slice(&NO_INDEX.to_le_bytes());
        out.extend_from_slice(&prefix.to_le_bytes());
        out.extend_from_slice(&uri.to_le_bytes());
        out
    }
}

#[cfg(test)]
mod tests {
    use super::test_support::*;
    use super::*;

    fn parse(bytes: &[u8]) -> AxmlDocument {
        AxmlDocument::parse(bytes).unwrap()
    }

    fn base_manifest(attributes: Vec<TestAttribute>, children: Vec<TestElement>) -> TestManifest {
        TestManifest::new(element(
            "manifest",
            vec![plain_string("package", "dev.mocika.shield.fixture")],
            vec![
                element(
                    "uses-sdk",
                    vec![android_int("minSdkVersion", ATTR_MIN_SDK_VERSION, 24)],
                    vec![],
                ),
                element("application", attributes, children),
            ],
        ))
    }

    fn attribute_names(document: &AxmlDocument) -> Vec<String> {
        document
            .application
            .attributes
            .iter()
            .map(|attribute| {
                document
                    .string_pool
                    .string(attribute.name)
                    .unwrap()
                    .to_string()
            })
            .collect()
    }

    fn meta_pairs(document: &AxmlDocument) -> Vec<(String, String)> {
        document
            .application_meta_chunks
            .iter()
            .map(|chunk| {
                let element = parse_start_element(chunk).unwrap();
                let name_indices = document.attribute_indices(&element, "name", ATTR_NAME);
                let value_indices = document.attribute_indices(&element, "value", ATTR_VALUE);
                assert_eq!(name_indices.len(), 1, "meta-data 缺少 android:name");
                assert_eq!(value_indices.len(), 1, "meta-data 缺少 android:value");
                let name = document
                    .typed_string(&element.attributes[name_indices[0]])
                    .unwrap()
                    .unwrap();
                let value = document
                    .typed_string(&element.attributes[value_indices[0]])
                    .unwrap()
                    .unwrap();
                (name, value)
            })
            .collect()
    }

    fn manifest_with_uses_sdk(attribute: Option<TestAttribute>) -> TestManifest {
        let mut children = Vec::new();
        if let Some(attribute) = attribute {
            children.push(element("uses-sdk", vec![attribute], vec![]));
        }
        children.push(element("application", vec![], vec![]));
        TestManifest::new(element(
            "manifest",
            vec![plain_string("package", "dev.mocika.shield.fixture")],
            children,
        ))
    }

    #[test]
    fn 未修改清单原样写回() {
        let manifest = base_manifest(
            vec![android_string("name", ATTR_NAME, "dev.demo.App")],
            vec![],
        );
        let bytes = manifest.encode();
        let document = parse(&bytes);
        assert_eq!(document.to_bytes().unwrap(), bytes);
    }

    #[test]
    fn utf8_与_utf16_字符串池追加保留旧索引并清除排序标记() {
        for utf8 in [false, true] {
            let manifest = base_manifest(
                vec![
                    android_string("name", ATTR_NAME, "dev.demo.App"),
                    android_string("label", 0x0101_0001, "旧标签😀"),
                ],
                vec![],
            )
            .with_utf8(utf8)
            .with_sorted_flag(true);
            let bytes = manifest.encode();
            let original = parse(&bytes);
            let old_count = original.string_pool.count();
            let old_strings: Vec<String> = (0..old_count)
                .map(|index| {
                    original
                        .string_pool
                        .string(index as u32)
                        .unwrap()
                        .to_string()
                })
                .collect();
            let old_data = original.string_pool.data.clone();
            assert_ne!(original.string_pool.flags & STRING_POOL_SORTED_FLAG, 0);

            let mut document = parse(&bytes);
            document
                .set_application_string_attribute("name", ATTR_NAME, "dev.mocika.shield.StubApp")
                .unwrap();
            document
                .append_meta_data(&[("rt.app", "dev.demo.App"), ("rt.long", "长字符串😀")])
                .unwrap();
            let output = document.to_bytes().unwrap();
            let edited = parse(&output);

            assert_eq!(edited.string_pool.flags & STRING_POOL_SORTED_FLAG, 0);
            assert_eq!(edited.string_pool.utf8, utf8);
            for (index, value) in old_strings.iter().enumerate() {
                assert_eq!(
                    edited.string_pool.string(index as u32).unwrap(),
                    value,
                    "旧字符串索引 {index} 不应变化"
                );
            }
            assert!(edited.string_pool.count() > old_count);
            assert!(edited.string_pool.data.starts_with(&old_data));
            assert_eq!(
                edited.read_application_name().unwrap().as_deref(),
                Some("dev.mocika.shield.StubApp")
            );
            assert_eq!(
                meta_pairs(&edited),
                vec![
                    ("rt.app".to_string(), "dev.demo.App".to_string()),
                    ("rt.long".to_string(), "长字符串😀".to_string()),
                ]
            );
        }
    }

    #[test]
    fn 替换应用名称并移除组件工厂且保留其他属性() {
        let manifest = base_manifest(
            vec![
                android_string("label", 0x0101_0001, "Native Fixture"),
                android_string("name", ATTR_NAME, "dev.demo.OldApplication"),
                android_boolean("extractNativeLibs", ATTR_EXTRACT_NATIVE_LIBS, false),
                android_string(
                    "appComponentFactory",
                    ATTR_APP_COMPONENT_FACTORY,
                    "androidx.core.app.CoreComponentFactory",
                ),
            ],
            vec![],
        );
        let bytes = manifest.encode();
        let original = parse(&bytes);
        assert_eq!(
            original.read_application_name().unwrap().as_deref(),
            Some("dev.demo.OldApplication")
        );
        assert_eq!(original.read_extract_native_libs().unwrap(), Some(false));
        assert_eq!(
            original
                .read_application_component_factory()
                .unwrap()
                .as_deref(),
            Some("androidx.core.app.CoreComponentFactory")
        );

        let mut document = parse(&bytes);
        document
            .set_application_string_attribute("name", ATTR_NAME, "dev.mocika.shield.StubApp")
            .unwrap();
        document
            .remove_application_attribute("appComponentFactory", ATTR_APP_COMPONENT_FACTORY)
            .unwrap();
        let output = document.to_bytes().unwrap();
        let edited = parse(&output);
        assert_eq!(
            attribute_names(&edited),
            vec!["label", "name", "extractNativeLibs"]
        );
        assert_eq!(
            edited.read_application_name().unwrap().as_deref(),
            Some("dev.mocika.shield.StubApp")
        );
        assert_eq!(edited.read_extract_native_libs().unwrap(), Some(false));
        assert_eq!(edited.read_application_component_factory().unwrap(), None);
        let label = edited
            .application
            .attributes
            .iter()
            .find(|attribute| edited.attribute_matches(attribute, "label", 0x0101_0001))
            .unwrap();
        assert_eq!(
            edited.typed_string(label).unwrap().as_deref(),
            Some("Native Fixture")
        );
    }

    #[test]
    fn 缺少属性名时追加并扩展资源映射() {
        let manifest = base_manifest(
            vec![android_string("label", 0x0101_0001, "Only Label")],
            vec![],
        );
        let bytes = manifest.encode();
        let original = parse(&bytes);
        assert_eq!(original.read_application_name().unwrap(), None);
        let old_map = original.resource_map.as_ref().unwrap().entries.clone();
        assert!(!old_map.is_empty());
        assert!(original.string_pool.find_string("name").is_none());
        assert!(original.string_pool.find_string("value").is_none());

        let mut document = parse(&bytes);
        document
            .set_application_string_attribute("name", ATTR_NAME, "dev.mocika.shield.StubApp")
            .unwrap();
        document
            .append_meta_data(&[("rt.app", "dev.demo.App"), ("rt.policy", "compatible")])
            .unwrap();
        let output = document.to_bytes().unwrap();
        let edited = parse(&output);
        assert_eq!(
            edited.read_application_name().unwrap().as_deref(),
            Some("dev.mocika.shield.StubApp")
        );
        assert_eq!(
            meta_pairs(&edited),
            vec![
                ("rt.app".to_string(), "dev.demo.App".to_string()),
                ("rt.policy".to_string(), "compatible".to_string()),
            ]
        );
        let map = &edited.resource_map.as_ref().unwrap().entries;
        let name_index = edited.string_pool.find_string("name").unwrap();
        let value_index = edited.string_pool.find_string("value").unwrap();
        assert_eq!(map.get(name_index as usize), Some(&ATTR_NAME));
        assert_eq!(map.get(value_index as usize), Some(&ATTR_VALUE));
        assert!(name_index as usize >= old_map.len());
        assert!(map[old_map.len()..name_index as usize]
            .iter()
            .all(|entry| *entry == 0));
    }

    #[test]
    fn 无资源映射时新增属性会插入映射块() {
        let manifest = base_manifest(
            vec![android_string("label", 0x0101_0001, "Only Label")],
            vec![],
        )
        .with_resource_map(false);
        let bytes = manifest.encode();
        let original = parse(&bytes);
        assert!(original.resource_map.is_none());

        let mut document = parse(&bytes);
        document
            .set_application_string_attribute("name", ATTR_NAME, "dev.mocika.shield.StubApp")
            .unwrap();
        document
            .append_meta_data(&[("rt.app", "dev.demo.App")])
            .unwrap();
        let output = document.to_bytes().unwrap();
        let edited = parse(&output);
        assert!(edited.resource_map.is_some());
        assert_eq!(
            edited.read_application_name().unwrap().as_deref(),
            Some("dev.mocika.shield.StubApp")
        );
        assert_eq!(
            meta_pairs(&edited),
            vec![("rt.app".to_string(), "dev.demo.App".to_string())]
        );
        let pool_position = edited
            .parts
            .iter()
            .position(|part| matches!(part, Part::StringPool))
            .unwrap();
        let map_position = edited
            .parts
            .iter()
            .position(|part| matches!(part, Part::ResourceMap))
            .unwrap();
        assert_eq!(map_position, pool_position + 1);
    }

    #[test]
    fn 属性名映射错误时追加新属性名而不是复用旧字符串() {
        let manifest = base_manifest(
            vec![
                android_string("name", 0x0101_0001, "dev.demo.OldApplication"),
                android_string("label", 0x0101_0001, "Native Fixture"),
            ],
            vec![],
        );
        let bytes = manifest.encode();
        let original = parse(&bytes);
        assert_eq!(original.read_application_name().unwrap(), None);
        let wrong_index = original.string_pool.find_string("name").unwrap();
        assert_eq!(
            original.resource_map.as_ref().unwrap().entry(wrong_index),
            Some(0x0101_0001)
        );

        let mut document = parse(&bytes);
        document
            .set_application_string_attribute("name", ATTR_NAME, "dev.mocika.shield.StubApp")
            .unwrap();
        let output = document.to_bytes().unwrap();
        let edited = parse(&output);
        assert_eq!(
            edited.read_application_name().unwrap().as_deref(),
            Some("dev.mocika.shield.StubApp")
        );
        let map = &edited.resource_map.as_ref().unwrap().entries;
        let mapped_name_indices: Vec<usize> = map
            .iter()
            .enumerate()
            .filter(|(_, resource_id)| **resource_id == ATTR_NAME)
            .map(|(index, _)| index)
            .collect();
        assert_eq!(mapped_name_indices.len(), 1);
        assert_ne!(mapped_name_indices[0], wrong_index as usize);
        assert_eq!(
            edited
                .string_pool
                .string(mapped_name_indices[0] as u32)
                .unwrap(),
            "name"
        );
        assert_eq!(attribute_names(&edited), vec!["name", "label", "name"]);
    }

    #[test]
    fn 保留字段检查只针对_application_直属_meta_data() {
        let manifest = base_manifest(
            vec![android_string("name", ATTR_NAME, "dev.demo.App")],
            vec![
                element(
                    "activity",
                    vec![],
                    vec![element(
                        "meta-data",
                        vec![android_string("name", ATTR_NAME, "rt.app")],
                        vec![],
                    )],
                ),
                element(
                    "meta-data",
                    vec![
                        android_string("name", ATTR_NAME, "rt.app"),
                        android_string("value", ATTR_VALUE, "x"),
                    ],
                    vec![],
                ),
            ],
        );
        let document = parse(&manifest.encode());
        let error = document
            .ensure_reserved_meta_available(&["rt.app", "rt.policy"])
            .unwrap_err();
        assert!(error.to_string().contains("已占用"));
        assert!(error.to_string().contains("rt.app"));

        let nested_only = base_manifest(
            vec![android_string("name", ATTR_NAME, "dev.demo.App")],
            vec![element(
                "activity",
                vec![],
                vec![element(
                    "meta-data",
                    vec![android_string("name", ATTR_NAME, "rt.app")],
                    vec![],
                )],
            )],
        );
        let nested_document = parse(&nested_only.encode());
        nested_document
            .ensure_reserved_meta_available(&["rt.app"])
            .unwrap();
    }

    #[test]
    fn meta_data_名称重复时拒绝() {
        let manifest = base_manifest(
            vec![android_string("name", ATTR_NAME, "dev.demo.App")],
            vec![element(
                "meta-data",
                vec![
                    android_string("name", ATTR_NAME, "rt.app"),
                    android_string("name", ATTR_NAME, "rt.policy"),
                ],
                vec![],
            )],
        );
        let document = parse(&manifest.encode());
        let error = document
            .ensure_reserved_meta_available(&["rt.app"])
            .unwrap_err();
        assert!(error.to_string().contains("重复"));
    }

    #[test]
    fn extract_native_libs_识别布尔字符串与未知类型() {
        let cases: Vec<(Option<TestAttribute>, Option<bool>)> = vec![
            (None, None),
            (
                Some(android_boolean(
                    "extractNativeLibs",
                    ATTR_EXTRACT_NATIVE_LIBS,
                    true,
                )),
                Some(true),
            ),
            (
                Some(android_boolean(
                    "extractNativeLibs",
                    ATTR_EXTRACT_NATIVE_LIBS,
                    false,
                )),
                Some(false),
            ),
            (
                Some(android_string(
                    "extractNativeLibs",
                    ATTR_EXTRACT_NATIVE_LIBS,
                    "true",
                )),
                Some(true),
            ),
            (
                Some(android_string(
                    "extractNativeLibs",
                    ATTR_EXTRACT_NATIVE_LIBS,
                    "false",
                )),
                Some(false),
            ),
            (
                Some(android_string(
                    "extractNativeLibs",
                    ATTR_EXTRACT_NATIVE_LIBS,
                    "maybe",
                )),
                None,
            ),
            (
                Some(android_reference(
                    "extractNativeLibs",
                    ATTR_EXTRACT_NATIVE_LIBS,
                    0x7f01_0001,
                )),
                None,
            ),
        ];
        for (attribute, expected) in cases {
            let manifest = base_manifest(attribute.into_iter().collect(), vec![]);
            let document = parse(&manifest.encode());
            assert_eq!(document.read_extract_native_libs().unwrap(), expected);
        }
    }

    #[test]
    fn 应用名称非字符串时安全失败() {
        let manifest = base_manifest(
            vec![android_reference("name", ATTR_NAME, 0x7f01_0001)],
            vec![],
        );
        let bytes = manifest.encode();
        let document = parse(&bytes);
        let error = document.read_application_name().unwrap_err();
        assert!(error.to_string().contains("不是字符串类型"));
        assert_eq!(document.to_bytes().unwrap(), bytes);
    }

    #[test]
    fn 组件工厂非字符串时读取失败但可安全移除() {
        let manifest = base_manifest(
            vec![android_reference(
                "appComponentFactory",
                ATTR_APP_COMPONENT_FACTORY,
                0x7f01_0002,
            )],
            vec![],
        );
        let mut document = parse(&manifest.encode());
        assert!(document
            .read_application_component_factory()
            .unwrap_err()
            .to_string()
            .contains("不是字符串类型"));
        document
            .remove_application_attribute("appComponentFactory", ATTR_APP_COMPONENT_FACTORY)
            .unwrap();
        let edited = parse(&document.to_bytes().unwrap());
        assert_eq!(edited.read_application_component_factory().unwrap(), None);
    }

    #[test]
    fn 缺少_android_命名空间时拒绝写入且不改写文档() {
        let manifest = TestManifest::new(element(
            "manifest",
            vec![plain_string("package", "dev.demo")],
            vec![element("application", vec![], vec![])],
        ))
        .with_android_namespace(false);
        let bytes = manifest.encode();

        let mut document = parse(&bytes);
        let error = document
            .set_application_string_attribute("name", ATTR_NAME, "dev.mocika.shield.StubApp")
            .unwrap_err();
        assert!(error.to_string().contains("未声明 android 命名空间"));
        assert_eq!(document.to_bytes().unwrap(), bytes);

        let mut document = parse(&bytes);
        let error = document
            .append_meta_data(&[("rt.app", "dev.demo.App")])
            .unwrap_err();
        assert!(error.to_string().contains("未声明 android 命名空间"));
        assert_eq!(document.to_bytes().unwrap(), bytes);
    }

    #[test]
    fn 读取_min_sdk_数值与预览代号() {
        let int_document = parse(&base_manifest(vec![], vec![]).encode());
        assert_eq!(int_document.read_min_sdk_version().unwrap(), Some(24));

        let string_document = parse(
            &manifest_with_uses_sdk(Some(android_string(
                "minSdkVersion",
                ATTR_MIN_SDK_VERSION,
                "21",
            )))
            .encode(),
        );
        assert_eq!(string_document.read_min_sdk_version().unwrap(), Some(21));

        let preview_document = parse(
            &manifest_with_uses_sdk(Some(android_string(
                "minSdkVersion",
                ATTR_MIN_SDK_VERSION,
                "S",
            )))
            .encode(),
        );
        assert_eq!(preview_document.read_min_sdk_version().unwrap(), None);

        let missing_document = parse(&manifest_with_uses_sdk(None).encode());
        assert_eq!(missing_document.read_min_sdk_version().unwrap(), None);

        let reference_document = parse(
            &manifest_with_uses_sdk(Some(android_reference(
                "minSdkVersion",
                ATTR_MIN_SDK_VERSION,
                0x7f01_0003,
            )))
            .encode(),
        );
        assert!(reference_document.read_min_sdk_version().is_err());
    }

    #[test]
    fn 分两次追加_meta_data_保持顺序() {
        let manifest = base_manifest(
            vec![android_string("name", ATTR_NAME, "dev.demo.App")],
            vec![],
        );
        let mut document = parse(&manifest.encode());
        document
            .set_application_string_attribute("name", ATTR_NAME, "dev.mocika.shield.StubApp")
            .unwrap();
        document
            .append_meta_data(&[("rt.app", "dev.demo.App"), ("rt.policy", "compatible")])
            .unwrap();
        let first = document.to_bytes().unwrap();
        let mut second = parse(&first);
        second
            .append_meta_data(&[
                ("rt.cache.schema", "1"),
                ("rt.cache.count", "2"),
                ("rt.cache.root", "abc"),
            ])
            .unwrap();
        let edited = parse(&second.to_bytes().unwrap());
        assert_eq!(
            meta_pairs(&edited),
            vec![
                ("rt.app".to_string(), "dev.demo.App".to_string()),
                ("rt.policy".to_string(), "compatible".to_string()),
                ("rt.cache.schema".to_string(), "1".to_string()),
                ("rt.cache.count".to_string(), "2".to_string()),
                ("rt.cache.root".to_string(), "abc".to_string()),
            ]
        );
        assert_eq!(
            edited.read_application_name().unwrap().as_deref(),
            Some("dev.mocika.shield.StubApp")
        );
    }

    #[test]
    fn 移除属性后修正特殊索引() {
        assert_eq!(adjust_special_index(0, &[true, false]), 0);
        assert_eq!(adjust_special_index(1, &[true, false]), 0);
        assert_eq!(adjust_special_index(2, &[true, false]), 1);
        assert_eq!(adjust_special_index(3, &[false, true, false]), 2);
        assert_eq!(adjust_special_index(2, &[false, false]), 2);
        assert_eq!(adjust_special_index(5, &[false]), 0);
    }

    #[test]
    fn 未识别块原样保留() {
        let mut bytes = base_manifest(
            vec![android_string("name", ATTR_NAME, "dev.demo.App")],
            vec![],
        )
        .encode();
        let mut unknown = Vec::new();
        unknown.extend_from_slice(&0x0199u16.to_le_bytes());
        unknown.extend_from_slice(&8u16.to_le_bytes());
        unknown.extend_from_slice(&8u32.to_le_bytes());
        bytes.extend_from_slice(&unknown);
        let total = u32::from_le_bytes(bytes[4..8].try_into().unwrap()) + unknown.len() as u32;
        bytes[4..8].copy_from_slice(&total.to_le_bytes());

        let mut document = parse(&bytes);
        document
            .append_meta_data(&[("rt.app", "dev.demo.App")])
            .unwrap();
        let output = document.to_bytes().unwrap();
        assert!(output
            .windows(unknown.len())
            .any(|window| window == unknown.as_slice()));
        let edited = parse(&output);
        assert_eq!(
            edited.read_application_name().unwrap().as_deref(),
            Some("dev.demo.App")
        );
        assert_eq!(
            meta_pairs(&edited),
            vec![("rt.app".to_string(), "dev.demo.App".to_string())]
        );
    }

    #[test]
    fn 异常结构失败关闭() {
        let valid = base_manifest(vec![], vec![]).encode();
        assert!(AxmlDocument::parse(&[]).is_err());
        assert!(AxmlDocument::parse(&valid[..valid.len() - 4]).is_err());

        let mut wrong_root = valid.clone();
        wrong_root[0..2].copy_from_slice(&0x0002u16.to_le_bytes());
        assert!(AxmlDocument::parse(&wrong_root).is_err());

        let mut wrong_size = valid.clone();
        let size = u32::from_le_bytes(wrong_size[4..8].try_into().unwrap()) + 4;
        wrong_size[4..8].copy_from_slice(&size.to_le_bytes());
        assert!(AxmlDocument::parse(&wrong_size).is_err());

        // 缺少字符串池：把首个块类型改成未知类型。
        let mut missing_pool = valid.clone();
        missing_pool[8..10].copy_from_slice(&0x0002u16.to_le_bytes());
        let error = AxmlDocument::parse(&missing_pool).err().unwrap();
        assert!(error.to_string().contains("缺少字符串池"));

        let no_application = TestManifest::new(element(
            "manifest",
            vec![plain_string("package", "dev.demo")],
            vec![element(
                "uses-sdk",
                vec![android_int("minSdkVersion", ATTR_MIN_SDK_VERSION, 24)],
                vec![],
            )],
        ));
        let error = AxmlDocument::parse(&no_application.encode()).err().unwrap();
        assert!(error.to_string().contains("未找到 <application>"));

        let duplicate_application = TestManifest::new(element(
            "manifest",
            vec![],
            vec![
                element("application", vec![], vec![]),
                element("application", vec![], vec![]),
            ],
        ));
        let error = AxmlDocument::parse(&duplicate_application.encode())
            .err()
            .unwrap();
        assert!(error.to_string().contains("多个 application"));

        let wrong_root_name = TestManifest::new(element(
            "notmanifest",
            vec![],
            vec![element("application", vec![], vec![])],
        ));
        assert!(AxmlDocument::parse(&wrong_root_name.encode()).is_err());

        // 把 application 的结束块改成未知类型，标签栈应无法正常闭合。
        let mut truncated_end = valid.clone();
        let mut offset = 8usize;
        let mut seen_first_end = false;
        let mut patched = false;
        while offset + 8 <= truncated_end.len() {
            let chunk_type = u16::from_le_bytes([truncated_end[offset], truncated_end[offset + 1]]);
            let chunk_size =
                u32::from_le_bytes(truncated_end[offset + 4..offset + 8].try_into().unwrap())
                    as usize;
            if chunk_type == RES_XML_END_ELEMENT_TYPE {
                if seen_first_end {
                    truncated_end[offset..offset + 2].copy_from_slice(&0x0199u16.to_le_bytes());
                    patched = true;
                    break;
                }
                seen_first_end = true;
            }
            offset += chunk_size;
        }
        assert!(patched);
        assert!(AxmlDocument::parse(&truncated_end).is_err());
    }

    #[test]
    fn 起始元素属性区越界或非法时拒绝() {
        let mut chunk = vec![0u8; 36];
        chunk[0..2].copy_from_slice(&RES_XML_START_ELEMENT_TYPE.to_le_bytes());
        chunk[2..4].copy_from_slice(&16u16.to_le_bytes());
        chunk[4..8].copy_from_slice(&36u32.to_le_bytes());
        chunk[16..20].copy_from_slice(&NO_INDEX.to_le_bytes());
        chunk[20..24].copy_from_slice(&NO_INDEX.to_le_bytes());
        chunk[24..26].copy_from_slice(&20u16.to_le_bytes());
        chunk[26..28].copy_from_slice(&20u16.to_le_bytes());
        chunk[28..30].copy_from_slice(&0u16.to_le_bytes());
        assert!(parse_start_element(&chunk).is_ok());

        let mut bad_start = chunk.clone();
        bad_start[24..26].copy_from_slice(&4u16.to_le_bytes());
        assert!(parse_start_element(&bad_start).is_err());

        let mut bad_size = chunk.clone();
        bad_size[26..28].copy_from_slice(&12u16.to_le_bytes());
        assert!(parse_start_element(&bad_size).is_err());

        let mut bad_count = chunk.clone();
        bad_count[28..30].copy_from_slice(&1u16.to_le_bytes());
        assert!(parse_start_element(&bad_count).is_err());

        let mut bad_header = chunk.clone();
        bad_header[2..4].copy_from_slice(&12u16.to_le_bytes());
        assert!(parse_start_element(&bad_header).is_err());
    }

    #[test]
    fn 追加整数元数据使用_int_dec_类型() {
        let manifest = base_manifest(vec![], vec![]);
        let mut document = AxmlDocument::parse(&manifest.encode()).unwrap();
        document
            .append_meta_data_values(&[
                ("rt.cache.schema", MetaDataValue::Integer(1)),
                ("rt.cache.count", MetaDataValue::Integer(2)),
                ("rt.cache.root", MetaDataValue::Text("abc")),
            ])
            .unwrap();
        let encoded = document.to_bytes().unwrap();
        let parsed = AxmlDocument::parse(&encoded).unwrap();
        assert_eq!(parsed.application_meta_chunks.len(), 3);
        let schema = parse_start_element(&parsed.application_meta_chunks[0]).unwrap();
        let schema_value = parsed.attribute_indices(&schema, "value", ATTR_VALUE)[0];
        assert_eq!(schema.attributes[schema_value].data_type, TYPE_INT_DEC);
        assert_eq!(schema.attributes[schema_value].data, 1);
        assert_eq!(schema.attributes[schema_value].raw_value, NO_INDEX);
        let count = parse_start_element(&parsed.application_meta_chunks[1]).unwrap();
        let count_value = parsed.attribute_indices(&count, "value", ATTR_VALUE)[0];
        assert_eq!(count.attributes[count_value].data_type, TYPE_INT_DEC);
        assert_eq!(count.attributes[count_value].data, 2);
        let root = parse_start_element(&parsed.application_meta_chunks[2]).unwrap();
        let root_value = parsed.attribute_indices(&root, "value", ATTR_VALUE)[0];
        assert_eq!(root.attributes[root_value].data_type, TYPE_STRING);
        assert_eq!(
            meta_pairs_from_bytes(&encoded),
            vec![
                ("rt.cache.schema".to_string(), "1".to_string()),
                ("rt.cache.count".to_string(), "2".to_string()),
                ("rt.cache.root".to_string(), "abc".to_string()),
            ]
        );
    }
}
