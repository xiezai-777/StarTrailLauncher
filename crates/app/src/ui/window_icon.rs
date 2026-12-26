//! The OS window icon is rasterized from the actual native brand vector.
//! No separate bitmap artwork, runtime dependency, or downloadable asset.
use super::{icons::{self, Icon, IconStyle}, theme};
use egui::{Color32, Context, IconData, Pos2, Rect, Shape, Vec2};
use egui::epaint::Primitive;

const SIZE: usize = 64;

fn rasterize_icon() -> IconData {
    let ctx = Context::default();
    let screen = Rect::from_min_size(Pos2::ZERO, Vec2::splat(SIZE as f32));
    let mut raw = egui::RawInput { screen_rect: Some(screen), ..Default::default() };
    raw.viewports.entry(egui::ViewportId::ROOT).or_default().native_pixels_per_point=Some(1.0);
    let mut out=ctx.run_ui(raw,|ui| {
        let painter=ui.painter().with_clip_rect(screen);
        painter.add(Shape::rect_filled(screen.shrink(2.0),14.0,theme::rgb(0x16,0x6b,0xc9)));
        icons::paint_styled(&painter,screen.shrink(9.0),Icon::Brand,Color32::WHITE,IconStyle::Filled);
    });
    out.textures_delta.clear();
    let primitives=ctx.tessellate(out.shapes,out.pixels_per_point);
    let mut rgba=vec![[0.0_f32;4];SIZE*SIZE];
    let edge=|a:Pos2,b:Pos2,c:Pos2| (b.x-a.x)*(c.y-a.y)-(b.y-a.y)*(c.x-a.x);
    for primitive in primitives {
        if let Primitive::Mesh(mesh)=primitive.primitive {
            for tri in mesh.indices.chunks_exact(3) {
                let [a,b,c]=[mesh.vertices[tri[0] as usize],mesh.vertices[tri[1] as usize],mesh.vertices[tri[2] as usize]];
                let area=edge(a.pos,b.pos,c.pos);
                if !area.is_finite() || area.abs()<0.00001 {continue;}
                let lo_x=a.pos.x.min(b.pos.x).min(c.pos.x).floor().clamp(0.0,SIZE as f32) as usize;
                let hi_x=a.pos.x.max(b.pos.x).max(c.pos.x).ceil().clamp(0.0,SIZE as f32) as usize;
                let lo_y=a.pos.y.min(b.pos.y).min(c.pos.y).floor().clamp(0.0,SIZE as f32) as usize;
                let hi_y=a.pos.y.max(b.pos.y).max(c.pos.y).ceil().clamp(0.0,SIZE as f32) as usize;
                let [ca,cb,cc]=[a.color.to_array(),b.color.to_array(),c.color.to_array()];
                for y in lo_y..hi_y {
                    for x in lo_x..hi_x {
                        let pt=egui::pos2(x as f32+0.5,y as f32+0.5);
                        if !primitive.clip_rect.contains(pt) {continue;}
                        let u=edge(b.pos,c.pos,pt)/area;
                        let v=edge(c.pos,a.pos,pt)/area;
                        let w=1.0-u-v;
                        if u< -0.00001||v< -0.00001||w< -0.00001 {continue;}
                        let src=std::array::from_fn::<f32,4,_>(|i| (u*ca[i] as f32+v*cb[i] as f32+w*cc[i] as f32)/255.0);
                        let dst=&mut rgba[y*SIZE+x];
                        for i in 0..4 { dst[i]=(src[i]+dst[i]*(1.0-src[3])).clamp(0.0,1.0); }
                    }
                }
            }
        }
    }
    let bytes=rgba.into_iter().flat_map(|p| {
        if p[3]<=0.00001 { [0,0,0,0] } else {
            [(255.0*p[0]/p[3]).round().clamp(0.0,255.0) as u8,
             (255.0*p[1]/p[3]).round().clamp(0.0,255.0) as u8,
             (255.0*p[2]/p[3]).round().clamp(0.0,255.0) as u8,
             (255.0*p[3]).round().clamp(0.0,255.0) as u8]
        }
    }).collect();
    IconData{rgba:bytes,width:SIZE as u32,height:SIZE as u32}
}

pub(crate) fn native_window_icon() -> std::sync::Arc<IconData> {
    static ICON: std::sync::OnceLock<std::sync::Arc<IconData>>=std::sync::OnceLock::new();
    ICON.get_or_init(||std::sync::Arc::new(rasterize_icon())).clone()
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn r13_window_icon_is_cached_transparent_and_contains_brand() {
        let a=native_window_icon();
        assert!(std::sync::Arc::ptr_eq(&a,&native_window_icon()));
        assert_eq!((a.width,a.height),(64,64));
        assert_eq!(a.rgba.len(),64*64*4);
        assert_eq!(a.rgba[3],0);
        assert!(a.rgba.chunks_exact(4).filter(|p|p[3]>200&&p[0]>235&&p[1]>235&&p[2]>235).count()>40);
        assert!(a.rgba.chunks_exact(4).filter(|p|p[3]>200&&p[2].saturating_sub(p[0])>20&&p[2].saturating_sub(p[1])>20).count()>300);
    }
}
