//! Local skin image I/O. PNG only, bounded decoding, legacy conversion.
//! Invoked on the existing account worker, never from the draw loop.
use image::{ImageEncoder, ImageFormat};
use startrail_core::model::{OfflineSkin,SkinModel};
use startrail_core::error::CoreError;
use std::{io::{Cursor,Read,Write},path::Path};

const MAX_PNG: usize=1024*1024;
fn skin_err(msg:impl Into<String>)->CoreError { CoreError::Http(msg.into()) }

pub fn import(path:&Path,model:SkinModel)->Result<OfflineSkin,CoreError>{
    if path.extension().and_then(|v|v.to_str()).is_none_or(|v|!v.eq_ignore_ascii_case("png")) {return Err(skin_err("请选择 PNG 皮肤文件"));}
    let meta=std::fs::metadata(path)?;
    if !meta.is_file() || meta.len() as u64>MAX_PNG as u64 {return Err(skin_err("皮肤必须是 ≤1 MiB 的本地 PNG 文件"));}
    let mut bytes=Vec::new();
    std::fs::File::open(path)?.take((MAX_PNG+1) as u64).read_to_end(&mut bytes)?;
    decode(&bytes,model)
}

pub fn decode(bytes:&[u8],model:SkinModel)->Result<OfflineSkin,CoreError>{
    // Verify signature and fixed IHDR before any image decompression/allocation.
    if bytes.len()>MAX_PNG || bytes.len()<33 || !bytes.starts_with(b"\x89PNG\r\n\x1a\n") || &bytes[12..16]!=b"IHDR" || bytes[8..12]!=13u32.to_be_bytes() {
        return Err(skin_err("不是有效的 PNG 皮肤，或文件过大"));
    }
    let w=u32::from_be_bytes(bytes[16..20].try_into().map_err(|_|skin_err("PNG 尺寸无效"))?);
    let h=u32::from_be_bytes(bytes[20..24].try_into().map_err(|_|skin_err("PNG 尺寸无效"))?);
    if w!=64 || (h!=64 && h!=32) {return Err(skin_err("支持标准 64×64 或旧版 64×32 像素皮肤"));}
    if h==32 && model==SkinModel::Slim {return Err(skin_err("64×32 旧版皮肤只能使用经典模型"));}
    let img=image::load_from_memory_with_format(bytes,ImageFormat::Png).map_err(|e|skin_err(format!("PNG 解码失败：{e}")))?.into_rgba8();
    if img.width()!=w || img.height()!=h {return Err(skin_err("PNG 尺寸不一致"));}
    let mut rgba=vec![0;OfflineSkin::PIXELS];
    rgba[..img.as_raw().len()].copy_from_slice(img.as_raw());
    if h==32{
        // Mirror the six faces of each legacy right limb into the modern left
        // limb region; swap outer/inner side faces rather than flipping a whole atlas.
        mirror_limb(&mut rgba,0,16,16,48);
        mirror_limb(&mut rgba,40,16,32,48);
    }
    // Base layers are always opaque in Minecraft Java; keep overlay alpha intact.
    let arm_w=if model==SkinModel::Slim {3} else {4};
    for (u,v,width,height,depth) in [(0,0,8,8,8),(16,16,8,12,4),(0,16,4,12,4),(16,48,4,12,4),(40,16,arm_w,12,4),(32,48,arm_w,12,4)]{
        for (x,y,w,h) in faces(u,v,width,height,depth) {
            for yy in y..y+h { for xx in x..x+w {rgba[(yy*64+xx)*4+3]=255;} }
        }
    }
    OfflineSkin::from_rgba(model,&rgba).ok_or_else(||skin_err("皮肤规格无效"))
}

// Front, back, physical right, physical left, top, bottom.
fn faces(u:usize,v:usize,w:usize,h:usize,d:usize)->[(usize,usize,usize,usize);6]{
    [(u+d,v+d,w,h),(u+d+w+d,v+d,w,h),(u,v+d,d,h),(u+d+w,v+d,d,h),(u+d,v,w,d),(u+d+w,v,w,d)]
}
fn mirror_limb(rgba:&mut [u8],su:usize,sv:usize,du:usize,dv:usize){
    let src=faces(su,sv,4,12,4);
    let dst=faces(du,dv,4,12,4);
    for (i,(dx,dy,w,h)) in dst.into_iter().enumerate(){
        let si=match i{2=>3,3=>2,_=>i};
        let (sx,sy,_,_)=src[si];
        for y in 0..h {for x in 0..w{
            let src_idx=((sy+y)*64+sx+(w-1-x))*4;
            let dst_idx=((dy+y)*64+dx+x)*4;
            let pixel:[u8;4]=rgba[src_idx..src_idx+4].try_into().unwrap();
            rgba[dst_idx..dst_idx+4].copy_from_slice(&pixel);
        }}
    }
}

pub fn encode(skin:&OfflineSkin)->Result<Vec<u8>,CoreError>{
    let rgba=skin.rgba().ok_or_else(||skin_err("皮肤数据损坏"))?;
    let mut out=Cursor::new(Vec::new());
    image::codecs::png::PngEncoder::new(&mut out).write_image(&rgba,64,64,image::ExtendedColorType::Rgba8)
        .map_err(|e|skin_err(format!("皮肤 PNG 导出失败：{e}")))?;
    Ok(out.into_inner())
}

/// Explicit export only. Do not overwrite an unrelated file without consent.
pub fn export(path:&Path,skin:&OfflineSkin)->Result<(),CoreError>{
    if path.extension().and_then(|p|p.to_str()).is_none_or(|e|!e.eq_ignore_ascii_case("png")){return Err(skin_err("导出文件名必须以 .png 结尾"));}
    let bytes=encode(skin)?;
    let mut file=std::fs::OpenOptions::new().write(true).create_new(true).open(path)
        .map_err(|e|skin_err(format!("无法导出皮肤（已有文件不会覆盖）：{e}")))?;
    if let Err(e)=file.write_all(&bytes).and_then(|_|file.sync_all()){
        drop(file); let _=std::fs::remove_file(path);return Err(e.into());
    }
    Ok(())
}

/// User-triggered local integration using CustomSkinLoader's documented
/// LocalSkin/skins/<player>.png path. Does not install/enable a mod, edit its
/// config, request any online skin service or overwrite another skin.
pub fn sync_to_instance(store:&startrail_core::config::Store,id:&str,instance_id:&str)->Result<std::path::PathBuf,CoreError>{
    use startrail_core::{model::LoaderType,paths::contained_join};
    let profile=store.list_offline_profiles().into_iter().find(|p|p.id==id)
        .ok_or_else(||skin_err("离线档案不存在"))?;
    let skin=profile.skin.as_ref().ok_or_else(||skin_err("请先导入本地皮肤"))?;
    let instance=store.instance(instance_id)?;
    if instance.loader==LoaderType::Vanilla {return Err(skin_err("原版实例不会加载本地皮肤；请使用安装了 CustomSkinLoader 的兼容模组实例"));}
    let root=store.paths().root().canonicalize()?;
    let game=match instance.game_dir_mode.as_str(){
        "shared"=>root.clone(),
        "isolated"=>contained_join(&store.paths().instance_dir(instance_id)?,Path::new("game"))?.canonicalize().map_err(|_|skin_err("实例游戏目录尚未创建"))?,
        _=>return Err(skin_err("实例游戏目录模式无效")),
    };
    if !game.starts_with(&root){return Err(skin_err("实例目录不在启动器数据根内"));}
    let mods=game.join("mods").canonicalize().map_err(|_|skin_err("当前实例还没有 mods 目录"))?;
    if !mods.starts_with(&game){return Err(skin_err("mods 目录指向实例之外"));}
    let found=std::fs::read_dir(&mods)?.filter_map(std::result::Result::ok).any(|entry|{
        let name=entry.file_name().to_string_lossy().to_ascii_lowercase();
        entry.file_type().is_ok_and(|t|t.is_file()) && name.ends_with(".jar") && name.contains("customskinloader")
    });
    if !found{return Err(skin_err("未检测到启用的 CustomSkinLoader JAR（请先在此实例安装对应版本并启用 LocalSkin）"));}
    let mut dir=game.clone();
    for part in ["CustomSkinLoader","LocalSkin","skins"]{
        let next=dir.join(part);
        if !next.exists(){std::fs::create_dir(&next)?;}
        let real=next.canonicalize()?;
        if !real.is_dir()||!real.starts_with(&game){return Err(skin_err("LocalSkin 目录指向实例之外"));}
        dir=real;
    }
    let target=contained_join(&dir,Path::new(&format!("{}.png",profile.name)))?;
    if target.exists(){
        let bytes=encode(skin)?;
        if std::fs::metadata(&target)?.len()==bytes.len() as u64 && std::fs::read(&target)?==bytes {
            return Ok(target);
        }
        return Err(skin_err("目标已有不同皮肤，未覆盖。请先备份或移除旧 PNG，再同步。"));
    }
    export(&target,skin)?;
    Ok(target)
}

#[cfg(test)]
mod tests{
    use super::*;
    fn png(w:u32,h:u32,pixels:Vec<u8>)->Vec<u8>{
        let mut out=Vec::new();
        image::codecs::png::PngEncoder::new(&mut out).write_image(&pixels,w,h,image::ExtendedColorType::Rgba8).unwrap();out
    }
    #[test]
    fn custom_skins_decode_and_preserve_overlay_alpha_and_model(){
        let mut pixels=vec![0;64*64*4];
        pixels[(8*64+8)*4..(8*64+8)*4+4].copy_from_slice(&[9,80,120,0]);
        pixels[(8*64+40)*4..(8*64+40)*4+4].copy_from_slice(&[220,60,80,100]);
        let skin=decode(&png(64,64,pixels),SkinModel::Slim).unwrap();
        assert_eq!(skin.model,SkinModel::Slim);
        let rgba=skin.rgba().unwrap();
        assert_eq!(&rgba[(8*64+8)*4..(8*64+8)*4+4],&[9,80,120,255]);
        assert_eq!(&rgba[(8*64+40)*4..(8*64+40)*4+4],&[220,60,80,100]);
        assert_eq!(decode(&encode(&skin).unwrap(),SkinModel::Slim).unwrap(),skin);
    }
    #[test]
    fn paint_export_and_csl_sync_are_explicit_non_overwriting(){
        use startrail_core::{config::{Store,InstanceCreate},model::LoaderType};
        let root=std::env::temp_dir().join(format!("startrail-offline-skin-sync-{}",std::process::id()));
        let _=std::fs::remove_dir_all(&root);
        let store=Store::open(&root).unwrap();
        let profile=store.create_offline_profile("LocalPlayer").unwrap();
        let skin=OfflineSkin::from_rgba(SkinModel::Classic,&vec![200;OfflineSkin::PIXELS]).unwrap();
        store.set_offline_skin(&profile.id,Some(skin.clone())).unwrap();
        let instance=store.create_instance(InstanceCreate{name:"SkinTest".into(),version_id:"1.21.4".into(),loader:LoaderType::Fabric,..Default::default()}).unwrap();
        let game=store.paths().instance_dir(&instance.id).unwrap().join("game");
        std::fs::create_dir_all(game.join("mods")).unwrap();
        assert!(sync_to_instance(&store,&profile.id,&instance.id).is_err());
        // Filename presence is only a safe local export gate; this fixture is not a real mod.
        std::fs::write(game.join("mods/CustomSkinLoader-test.jar"),b"fixture").unwrap();
        let result=sync_to_instance(&store,&profile.id,&instance.id).unwrap();
        assert!(result.ends_with("CustomSkinLoader/LocalSkin/skins/LocalPlayer.png"));
        assert_eq!(std::fs::read(&result).unwrap(),encode(&skin).unwrap());
        assert_eq!(sync_to_instance(&store,&profile.id,&instance.id).unwrap(),result);
        std::fs::write(&result,b"user's own skin").unwrap();
        assert!(sync_to_instance(&store,&profile.id,&instance.id).is_err());
        assert_eq!(std::fs::read(&result).unwrap(),b"user's own skin");
        let export_path=root.join("skin.png");
        export(&export_path,&skin).unwrap();
        assert!(export(&export_path,&skin).is_err());
        assert_eq!(std::fs::read(&export_path).unwrap(),encode(&skin).unwrap());
        std::fs::remove_dir_all(root).unwrap();
    }

    #[test]
    fn legacy_skin_mirrors_limbs_and_rejects_bad_input(){
        let mut pixels=vec![0;64*32*4];
        pixels[(20*64+4)*4..(20*64+4)*4+4].copy_from_slice(&[100,80,90,255]);
        let bytes=png(64,32,pixels);
        let skin=decode(&bytes,SkinModel::Classic).unwrap();let rgba=skin.rgba().unwrap();
        assert_eq!(&rgba[(52*64+23)*4..(52*64+23)*4+4],&[100,80,90,255]);
        assert!(decode(&bytes,SkinModel::Slim).is_err());
        assert!(decode(&png(4,4,vec![0;4*4*4]),SkinModel::Classic).is_err());
        assert!(decode(b"not png",SkinModel::Classic).is_err());
    }
}
