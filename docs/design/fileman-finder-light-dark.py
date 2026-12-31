# -*- coding: utf-8 -*-
import html, os

FONT = "'Segoe UI Variable Text','Segoe UI','Microsoft YaHei UI','Microsoft YaHei',sans-serif"
FONT_D = "'Segoe UI Variable Display','Segoe UI Semibold','Microsoft YaHei UI',sans-serif"

LIGHT = dict(
    page="#EEF0F4", content="#FFFFFF", sidebar="#F4F6F9", sel="#EAF1FC", sel_border="#D3E1F6",
    ink="#1B1F25", ink2="#56606B", ink3="#737C87", hair="#E6E9EF", hair2="#EFF1F5",
    accent="#2F6FE0", accent_soft="#E8F0FD", accent_ink="#1F4F9E",
    hover="#F4F6F9", frame="#DEE3EA", shadow="rgba(23,30,42,.18)", thumb="#F2F5F9",
    head="#737C87", seg="#F1F3F7", seg_on="#FFFFFF", seg_shadow="rgba(24,33,48,.14)",
    tab_on="#EDF2F9", btn_ink="#6B7480", disabled="#C6CDD6", folder="#8FA6C4",
    glass="#FBFCFE", glass_a=0.64,
    side_sel="#E7EFFB", search="#F2F4F8", white="#FFFFFF", dots="#B7BFCA", mini="#FFFFFF",
    title="浅色",
)
DARK = dict(
    page="#EEF0F4", content="#15171C", sidebar="#101216", sel="#1E2836", sel_border="#2C3B4F",
    ink="#E9ECF1", ink2="#A3ACB7", ink3="#87909C", hair="#262A32", hair2="#1F2229",
    accent="#7AACFF", accent_soft="#1B2533", accent_ink="#BFD7FF",
    hover="#1B1F26", frame="#2A2E36", shadow="rgba(6,8,12,.55)", thumb="#1C2027",
    head="#87909C", seg="#22262E", seg_on="#2E3440", seg_shadow="rgba(0,0,0,.35)",
    tab_on="#20252D", btn_ink="#98A1AC", disabled="#4A525C", folder="#7E93B3",
    glass="#171A20", glass_a=0.70,
    side_sel="#1C2838", search="#1E222A", white="#FFFFFF", dots="#5C6570", mini="#1A1E25",
    title="深色",
)

TYPE = {
    "md":   "#5B8DEF",
    "png":  "#BE86B2",
    "toml": "#C9903F",
    "rs":   "#D2703C",
    "lock": "#7C8798",
    "txt":  "#8B8F97",
}

def esc(s): return html.escape(s, quote=True)

def text(x, y, s, size=12.5, fill="#1B1F25", weight=400, anchor="start", family=FONT, opacity=None, spacing=None):
    o = f' opacity="{opacity}"' if opacity is not None else ""
    sp = f' letter-spacing="{spacing}"' if spacing is not None else ""
    return (f'<text x="{x:.2f}" y="{y:.2f}" font-family="{family}" font-size="{size}" '
            f'font-weight="{weight}" fill="{fill}" text-anchor="{anchor}"{o}{sp} '
            f'dominant-baseline="central">{esc(s)}</text>')

def rect(x,y,w,h,fill,rx=0,stroke=None,sw=1,opacity=None):
    o=f' opacity="{opacity}"' if opacity is not None else ""
    st=f' stroke="{stroke}" stroke-width="{sw}"' if stroke else ""
    return f'<rect x="{x:.2f}" y="{y:.2f}" width="{w:.2f}" height="{h:.2f}" rx="{rx}" fill="{fill}"{st}{o}/>'

def line(x1,y1,x2,y2,stroke,opacity=1):
    return f'<line x1="{x1:.2f}" y1="{y1:.2f}" x2="{x2:.2f}" y2="{y2:.2f}" stroke="{stroke}" stroke-width="1" opacity="{opacity}"/>'

def icon(ident, x, y, size=16, color="#5F6873", sw=1.6):
    return (f'<use href="#{ident}" x="{x:.2f}" y="{y:.2f}" width="{size}" height="{size}" '
            f'style="color:{color}" stroke-width="{sw}"/>')

def folder_icon(x, y, size, color):
    s=size/18.0
    return (f'<g transform="translate({x:.2f},{y:.2f}) scale({s:.3f})">'
            f'<path d="M1.6 5.1c0-.9.7-1.6 1.6-1.6h3.4c.5 0 .9.2 1.2.6l.9 1.2h6.1c.9 0 1.6.7 1.6 1.6v6.6c0 .9-.7 1.6-1.6 1.6H3.2c-.9 0-1.6-.7-1.6-1.6z" fill="{color}"/>'
            f'<path d="M1.6 7.4h14.8v6.1c0 .9-.7 1.6-1.6 1.6H3.2c-.9 0-1.6-.7-1.6-1.6z" fill="#FFFFFF" opacity=".14"/>'
            f'</g>')

def file_icon(x, y, size, color):
    s=size/18.0
    return (f'<g transform="translate({x:.2f},{y:.2f}) scale({s:.3f})">'
            f'<path d="M4.1 1.7h6.3l3.5 3.5v10.2c0 .6-.5 1.1-1.1 1.1H4.1c-.6 0-1.1-.5-1.1-1.1V2.8c0-.6.5-1.1 1.1-1.1z" fill="{color}"/>'
            f'<path d="M10.4 1.7v3.5h3.5" fill="#FFFFFF" opacity=".38"/>'
            f'<rect x="5.2" y="8.3" width="6.7" height="1.15" rx=".55" fill="#FFFFFF" opacity=".78"/>'
            f'<rect x="5.2" y="10.9" width="4.6" height="1.15" rx=".55" fill="#FFFFFF" opacity=".55"/>'
            f'</g>')

def wallpaper():
    s=[rect(0,0,1240,1730,"#E4E9F1")]
    s.append('<circle cx="140" cy="470" r="340" fill="#BBD0E9"/>')
    s.append('<circle cx="150" cy="1230" r="300" fill="#A9C0DE"/>')
    s.append('<circle cx="1150" cy="1700" r="300" fill="#E8DCCB"/>')
    return "".join(s)

def glass_layer(t, X, Y, W, H, gid):
    s=[f'<g clip-path="url(#clip{gid})">']
    s.append(f'<g filter="url(#glassBlur)">{wallpaper()}</g>')
    s.append(rect(X,Y,W,H,t["glass"],0,opacity=t["glass_a"]))
    s.append('</g>')
    return "".join(s)

def preview_thumb(t, x, y, w, h):
    """A menu-bar screenshot scaled down: flat wallpaper, top bar, windows."""
    s=[]
    s.append(rect(x,y,w,h,t["thumb"],9,stroke=t["hair"]))
    mx,my,mw,mh=x+14,y+12,w-28,h-24
    s.append(rect(mx,my,mw,mh,"#1C2433",6))
    # menu bar with a quiet status cluster on the right
    s.append(rect(mx,my,mw,15,"#2B3547",6))
    s.append(rect(mx,my+9,mw,6,"#2B3547"))
    for i in range(3):
        s.append(rect(mx+mw-58+i*13,my+5.5,7,4,"#7E8CA4",1.5))
    s.append(rect(mx+mw-19,my+5,11,5,"#7E8CA4",1.2))
    # window silhouettes
    s.append(rect(mx+22,my+32,62,40,"#2A3446",4))
    s.append(rect(mx+92,my+24,84,52,"#232C3C",4))
    s.append(rect(mx+184,my+38,40,30,"#2A3446",4))
    return "".join(s)

def draw_window(t, X, Y, W=1120, H=700, gid="w"):
    s=[]
    s.append(f'<defs><clipPath id="clip{gid}"><rect x="{X}" y="{Y}" width="{W}" height="{H}" rx="14"/></clipPath>'
             f'<filter id="winShadow-{gid}" x="-15%" y="-10%" width="130%" height="130%">'
             f'<feDropShadow dx="0" dy="18" stdDeviation="26" flood-color="{"#101826" if t["title"]=="浅色" else "#000000"}" flood-opacity="{0.18 if t["title"]=="浅色" else 0.5}"/></filter></defs>')
    s.append(f'<g filter="url(#winShadow-{gid})">')
    s.append(glass_layer(t,X,Y,W,H,gid))
    s.append(f'<g clip-path="url(#clip{gid})">')
    # content and inspector stay opaque; sidebar, chrome and status bar are glass
    cx0=X+208; cy0=Y+90; cw0=W-208-296; ch0=H-90-32
    s.append(f'<path d="M {cx0+12} {cy0} H {cx0+cw0} V {cy0+ch0} H {cx0} V {cy0+12} Q {cx0} {cy0} {cx0+12} {cy0} Z" fill="{t["content"]}"/>')
    s.append(rect(X+W-296,Y+90,296,H-90-32,t["content"]))
    s.append(line(X+208,Y+44,X+208,Y+H-32,t["hair"]))
    th=44
    s.append(line(X,Y+th,X+W,Y+th,t["hair"]))
    tab_y=Y+8; tab_h=28
    s.append(rect(X+12,tab_y,132,tab_h,t["tab_on"],8))
    s.append(f'<circle cx="{X+26}" cy="{tab_y+14}" r="2.6" fill="{t["accent"]}"/>')
    s.append(text(X+36,tab_y+14,"screenshots",12.5,t["ink"],500))
    s.append(icon("x",X+120,tab_y+8,12,t["ink3"],1.8))
    s.append(icon("folder",X+154,tab_y+9,11,t["ink3"]))
    s.append(text(X+172,tab_y+14,"AdvancedUI",12.5,t["ink2"],400))
    s.append(icon("plus",X+278,tab_y+8,13,t["ink3"],1.8))
    for i,(col,glyph) in enumerate((("#FF5F57","close"),("#28C840","max"),("#0A84FF","min"))):
        cx=X+W-96+i*26
        s.append(f'<circle cx="{cx}" cy="{tab_y+14}" r="5.5" fill="{col}"/>')
        s.append(f'<circle cx="{cx}" cy="{tab_y+14}" r="5.5" fill="none" stroke="#000000" stroke-opacity=".10"/>')
    ty=Y+th; tbh=46
    s.append(line(X,Y+th+tbh,X+W,Y+th+tbh,t["hair"]))
    s.append(icon("back",X+18,ty+13,20,t["ink2"],1.7))
    s.append(icon("fwd",X+48,ty+13,20,t["disabled"],1.7))
    s.append(text(X+80,ty+23,"screenshots",14,t["ink"],600,family=FONT_D))
    seg_w=96; seg_x=X+W-16-seg_w; seg_y=ty+9
    s.append(rect(seg_x,seg_y,seg_w,28,t["seg"],7,stroke=t["hair"]))
    for i,gid2 in enumerate(("list","grid","cols")):
        cx=seg_x+3+i*30
        if i==0:
            s.append(rect(cx,seg_y+2,30,24,t["seg_on"],5,stroke=t["hair"]))
            s.append(icon(gid2,cx+8,seg_y+8,14,t["ink"]))
        else:
            s.append(icon(gid2,cx+8,seg_y+8,14,t["ink3"]))
    s.append(icon("sort",seg_x-38,ty+16,15,t["ink2"],1.7))
    s.append(icon("dots",seg_x-72,ty+16,15,t["ink2"],1.6))
    sx=seg_x-72-14-160; sy=ty+9
    s.append(rect(sx,sy,160,28,t["search"],7,stroke=t["hair"]))
    s.append(icon("search",sx+9,sy+7,14,t["ink3"],1.6))
    s.append(text(sx+28,sy+14,"搜索",12,t["ink3"]))
    by=Y+th+tbh; bh=H-th-tbh-32
    s.append(text(X+22,by+18,"个人收藏",11,t["ink3"],500))
    side_rows=[("home","首页",False),("download","下载",False),("doc","文档",False),("image","图片",False),("music","音乐",False)]
    ry=by+34
    for gid2,label,on in side_rows:
        cy=ry+15
        s.append(icon(gid2,X+22,ry+7,16,t["ink2"]))
        s.append(text(X+48,cy,label,12.5,t["ink"],400))
        ry+=30
    s.append(text(X+22,ry+14,"设备",11,t["ink3"],500))
    ry+=30
    s.append(rect(X+10,ry-2,188,34,t["side_sel"],7))
    s.append(icon("drive",X+22,ry+6,16,t["accent"]))
    s.append(text(X+48,ry+13,"软件 (G:)",12.5,t["ink"],500))
    s.append(rect(X+48,ry+23,128,2.5,t["hair"],1.25))
    s.append(rect(X+48,ry+23,121,2.5,t["accent"],1.25))
    s.append(text(X+184,ry+13,"94%",10.5,t["ink3"],400,anchor="end"))
    ry+=36
    s.append(icon("drive",X+22,ry+6,16,t["ink2"]))
    s.append(text(X+48,ry+13,"本地磁盘 (C:)",12.5,t["ink2"],400))
    ry+=36
    s.append(line(X+14,ry,X+194,ry,t["hair"]))
    ry+=14
    s.append(icon("trash",X+22,ry+6,16,t["ink2"]))
    s.append(text(X+48,ry+13,"回收站",12.5,t["ink"],400))
    sy2=Y+H-32-40
    s.append(icon("gear",X+22,sy2+7,16,t["ink2"]))
    s.append(text(X+48,sy2+15,"设置",12.5,t["ink"],400))
    cx=X+208; cw=W-208-296
    name_x=cx+16; date_x=cx+202; size_right=cx+400; kind_x=cx+424
    hy=by; hh=27
    s.append(text(name_x,hy+14,"名称",11,t["ink2"],500))
    s.append(text(date_x,hy+14,"修改日期",11,t["head"],500))
    s.append(text(size_right,hy+14,"大小",11,t["head"],500,anchor="end"))
    s.append(text(kind_x,hy+14,"种类",11,t["head"],500))

    s.append(line(cx,hy+hh,cx+cw,hy+hh,t["hair2"]))
    rows=[
        ("bar-click-hud.png","png","2026-11-18 23:37","11.3 KB",False),
        ("bar-now.png","png","2026-11-18 21:50","33.7 KB",False),
        ("bar-right.png","png","2026-11-18 13:14","41.5 KB",True),
        ("bar-sound-after-fix.png","png","2026-11-18 23:37","2.2 KB",False),
        ("c0.png","png","2026-11-18 20:07","2.2 KB",False),
        ("c1.png","png","2026-11-18 20:07","2.3 KB",False),
        ("c2.png","png","2026-11-18 20:07","2.3 KB",False),
        ("c3.png","png","2026-11-18 20:07","2.2 KB",False),
        ("c4.png","png","2026-11-18 20:07","2.2 KB",False),
        ("c5.png","png","2026-11-18 20:07","2.2 KB",False),
        ("caret-burst.png","png","2026-11-18 20:07","21.6 KB",False),
        ("caret-strip.png","png","2026-11-18 20:07","28.8 KB",False),
        ("caret0.png","png","2026-11-18 20:07","2.3 KB",False),
        ("caret1.png","png","2026-11-18 20:07","1.1 KB",False),
        ("caret2.png","png","2026-11-18 20:07","1.3 KB",False),
        ("caret3.png","png","2026-11-18 20:07","1.5 KB",False),
    ]
    rtop=hy+hh
    for i,(name,kind,date,size,on) in enumerate(rows):
        yy=rtop+i*34
        if on:
            s.append(rect(cx+8,yy+1.5,cw-16,31,t["sel"],7,stroke=t["sel_border"]))
        s.append(file_icon(cx+16,yy+8,18,TYPE[kind]))
        s.append(text(cx+40,yy+17,name,12.5,t["ink"],500 if on else 400))
        s.append(text(date_x,yy+17,date,12,t["ink2"] if on else t["ink3"],400))
        s.append(text(size_right,yy+17,size,12,t["ink2"] if on else t["ink3"],400,anchor="end"))
        s.append(text(kind_x,yy+17,"PNG 图片",12,t["ink2"] if on else t["ink3"],400))
    # overlay scrollbar thumb (macOS style: thumb only)
    th_top=rtop+10; th_h=(bh-hh-20)*16/241
    s.append(rect(cx+cw-9,th_top,4,th_h,t["ink3"],2,opacity=.45))
    ix=X+W-296
    s.append(line(ix,Y+th+tbh,ix,Y+H-32,t["hair"]))
    px=ix+18; pw=260
    s.append(preview_thumb(t,px,by+18,240,152))
    s.append(text(px,by+192,"bar-right.png",13.5,t["ink"],600))
    s.append(text(px,by+210,"PNG 图片",11.5,t["ink3"]))
    s.append(line(px,by+228,px+240,by+228,t["hair2"]))
    metas=[("大小","41.5 KB"),("修改","2026-11-18 13:14"),("尺寸","1920 × 1080")]
    for i,(k,v) in enumerate(metas):
        yy=by+248+i*26
        s.append(text(px,yy,k,11.5,t["ink3"]))
        s.append(text(px+240,yy,v,11.5,t["ink2"],400,anchor="end"))
    s.append(text(px,by+248+3*26,"位置",11.5,t["ink3"]))
    s.append(text(px,by+248+3*26+20,"G:\\CodeProject\\AdvancedUI\\docs\\screenshots",11,t["ink2"]))
    sy3=Y+H-32
    s.append(line(X,sy3,X+W,sy3,t["hair"]))
    segs=[(16,"G:","ink2"),(34,"›","ink3"),(50,"CodeProject","ink2"),(119,"›","ink3"),
          (135,"AdvancedUI","ink2"),(207,"›","ink3"),(223,"docs","ink2"),(261,"›","ink3"),
          (277,"screenshots","ink")]
    for xx,seg,col in segs:
        if seg=="›":
            s.append(icon("chev",X+xx-1,sy3+10,11,t["ink3"],1.8))
        else:
            s.append(text(X+xx,sy3+16,seg,11.5,t[col],500 if col=="ink" else 400))
    s.append(text(X+W-16,sy3+16,"剩余 55 GB",11.5,t["ink3"],400,anchor="end"))
    s.append(text(X+W-112,sy3+16,"241 项，已选 1 项",11.5,t["ink3"],400,anchor="end"))
    s.append('</g>')
    s.append(rect(X,Y,W,H,"none",14,stroke=t["frame"]))
    s.append('</g>')
    return "".join(s)

def icons():
    d = {
      "back": '<path d="M14.5 6 8.5 12l6 6"/>',
      "fwd": '<path d="M9.5 6l6 6-6 6"/>',
      "list": '<path d="M4 7h16M4 12h16M4 17h16"/>',
      "grid": '<rect x="4" y="4" width="6.5" height="6.5" rx="1.4"/><rect x="13.5" y="4" width="6.5" height="6.5" rx="1.4"/><rect x="4" y="13.5" width="6.5" height="6.5" rx="1.4"/><rect x="13.5" y="13.5" width="6.5" height="6.5" rx="1.4"/>',
      "cols": '<rect x="3.5" y="4.5" width="17" height="15" rx="2"/><path d="M9.5 4.5v15M15 4.5v15"/>',
      "sort": '<path d="M8 5v14M8 19l-3-3M8 19l3-3M16 19V5M16 5l-3 3M16 5l3 3"/>',
      "dots": '<circle cx="6" cy="12" r="1.5" fill="currentColor" stroke="none"/><circle cx="12" cy="12" r="1.5" fill="currentColor" stroke="none"/><circle cx="18" cy="12" r="1.5" fill="currentColor" stroke="none"/>',
      "search": '<circle cx="11" cy="11" r="6"/><path d="m16 16 4 4"/>',
      "x": '<path d="M6 6l12 12M18 6 6 18"/>',
      "plus": '<path d="M12 5v14M5 12h14"/>',
      "folder": '<path d="M3.5 7.5A1.5 1.5 0 0 1 5 6h4l2 2.5h8A1.5 1.5 0 0 1 20.5 10v7A1.5 1.5 0 0 1 19 18.5H5A1.5 1.5 0 0 1 3.5 17z"/>',
      "home": '<path d="M4 10.5 12 4l8 6.5V19a1 1 0 0 1-1 1h-5v-6H10v6H5a1 1 0 0 1-1-1z"/>',
      "download": '<path d="M12 4v10M8 10.5l4 4 4-4M5 19h14"/>',
      "doc": '<path d="M6.5 4h7l4 4v11a1 1 0 0 1-1 1h-10a1 1 0 0 1-1-1V5a1 1 0 0 1 1-1z"/><path d="M13.4 4.3V8.5h4.1"/>',
      "image": '<rect x="4" y="5.5" width="16" height="13" rx="2"/><circle cx="9" cy="10" r="1.4"/><path d="m6 16 4.5-4 3 2.6L16 12l2 2.4"/>',
      "music": '<path d="M9 17V6l10-2v11"/><circle cx="6.5" cy="17.5" r="2.5"/><circle cx="16.5" cy="15.5" r="2.5"/>',
      "drive": '<rect x="4" y="6" width="16" height="12" rx="2.5"/><path d="M4 13h16"/><circle cx="7.5" cy="15.4" r=".9" fill="currentColor" stroke="none"/>',
      "trash": '<path d="M4.5 7h15M9.5 7V4.8h5V7M6.8 7l.9 12.2a1 1 0 0 0 1 .8h6.6a1 1 0 0 0 1-.8L17.2 7"/>',
      "gear": '<circle cx="12" cy="12" r="2.6"/><path d="M12 4v1.8M12 18.2V20M4 12h1.8M18.2 12H20M6.3 6.3l1.3 1.3M16.4 16.4l1.3 1.3M17.7 6.3l-1.3 1.3M7.6 16.4l-1.3 1.3"/>',
      "caret": '<path d="m6 9 6 6 6-6"/>',
      "chev": '<path d="m9 5 6 7-6 7"/>',
      "min": '<path d="M6 12h12"/>',
      "max": '<rect x="6.5" y="6.5" width="11" height="11" rx="1.6"/>',
      "close": '<path d="M7 7l10 10M17 7 7 17"/>',
    }
    out=['<defs>']
    for name,body in d.items():
        out.append(f'<symbol id="{name}" viewBox="0 0 24 24" fill="none" stroke="currentColor" stroke-width="1.6" stroke-linecap="round" stroke-linejoin="round">{body}</symbol>')
    out.append('</defs>')
    return "".join(out)

def sheet():
    W=1240; H=1730
    s=[f'<svg xmlns="http://www.w3.org/2000/svg" width="{W}" height="{H}" viewBox="0 0 {W} {H}">']
    s.append(wallpaper())
    s.append('<defs><filter id="glassBlur" x="-10%" y="-10%" width="120%" height="120%"><feGaussianBlur stdDeviation="22"/></filter></defs>')
    s.append(icons())
    s.append(text(60,44,"Winova 文件管理器",20,"#161A20",600,family=FONT_D))
    # window-control hover state, shown beside the title
    s.append(text(946,44,"窗控 hover",11,"#6B7480",500,anchor="end"))
    for i,(col,glyph) in enumerate((("#FF5F57","×"),("#28C840","+"),("#0A84FF","−"))):
        ccx=982+i*30
        s.append(f'<circle cx="{ccx}" cy="44" r="7" fill="{col}"/>')
        s.append(text(ccx,44,glyph,9,"#232A34",700,anchor="middle"))
    s.append(text(60,70,"按 Finder 的信息架构重排 · 同一界面浅色与深色对照",12.5,"#6B7480"))
    s.append(text(60,100,"浅色",11,"#8A929C",500))
    s.append(draw_window(LIGHT,60,112,gid="lt"))
    s.append(text(60,852,"深色",11,"#8A929C",500))
    s.append(draw_window(DARK,60,864,gid="dk"))
    ty=1640
    s.append(text(60,ty,"色板",11,"#6B7480",500))
    def chips(y, items):
        x=60
        for name,val in items:
            s.append(rect(x,y-10,14,14,val,4,stroke="#D5DAE2"))
            s.append(text(x+20,y-3,f"{name} {val}",10.5,"#5F6873"))
            x+= len(name)*7 + 118
    chips(ty+24, [("画布","#FFFFFF"),("边栏","#F4F6F9"),("发丝线","#E6E9EF"),("正文","#1B1F25"),("强调","#2F6FE0")])
    chips(ty+48, [("画布","#15171C"),("边栏","#101216"),("发丝线","#262A32"),("正文","#E9ECF1"),("强调","#7AACFF")])
    s.append(text(60,ty+82,"侧栏、标题栏/工具栏与底部路径栏为毛玻璃（单层模糊）；内容区与检查器不透明。强调色只给当前位置与选中项。",11,"#8A929C"))
    s.append('</svg>')
    return "".join(s)

svg = sheet()
out = os.path.join(os.path.dirname(__file__), "fileman-finder-mockup.svg")
with open(out, "w", encoding="utf-8") as f:
    f.write(svg)
print(out, len(svg))
