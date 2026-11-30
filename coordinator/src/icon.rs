const Z: [[u8; 5]; 7] = [
    *b"#####", *b"....#", *b"...#.", *b"..#..", *b".#...", *b"#....", *b"#####",
];

pub fn pixels(size: usize, rgb: [u8; 3], development: bool) -> Vec<u8> {
    let mut bitmap = vec![0; size * size * 4];
    let scale = (size / 9).max(1);
    let left = (size - 5 * scale) / 2;
    let top = (size - 7 * scale) / 2;
    for y in 0..size {
        for x in 0..size {
            let dx = x as isize * 2 + 1 - size as isize;
            let dy = y as isize * 2 + 1 - size as isize;
            let radius = size as isize - 1;
            let letter = x >= left
                && y >= top
                && Z.get((y - top) / scale)
                    .and_then(|row| row.get((x - left) / scale))
                    == Some(&b'#');
            let badge = development && x >= size * 3 / 4 && y >= size * 3 / 4;
            let pixel = if letter {
                [255, 255, 255, 255]
            } else if badge {
                [255, 222, 140, 255]
            } else if dx * dx + dy * dy <= radius * radius {
                [rgb[2], rgb[1], rgb[0], 255]
            } else {
                [0, 0, 0, 0]
            };
            let offset = (y * size + x) * 4;
            bitmap[offset..offset + 4].copy_from_slice(&pixel);
        }
    }
    bitmap
}
