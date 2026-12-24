// Orthographic projection shared by the board, picking, screen effects and
// the WebGL mesh pass. World z points north. Model d points south.
'use strict';

const Scene3D = (() => {
  class Camera {
    constructor(view) {
      this.view = view;
      this.orbit();
    }
    orbit(yaw = -0.23, pitch = 0.83) {
      this.yaw = yaw;
      this.pitch = Math.max(0.24, Math.min(Math.PI / 2, pitch));
      this.c = Math.cos(yaw);
      this.s = Math.sin(yaw);
      this.rise = Math.sin(this.pitch);
      this.lift = Math.cos(this.pitch);
    }
    dragOrbit(dx, dy) {
      this.orbit(this.yaw - dx * .008, this.pitch + dy * .006);
    }
    fit(hw, hd) {
      const { w, h } = this.view;
      return Math.min(w * 0.94 / (2 * (hw * Math.abs(this.c) + hd * Math.abs(this.s))),
        h * 0.84 / (2 * (hw * Math.abs(this.s) + hd * Math.abs(this.c)) * this.rise + 24));
    }
    point(x, z, height = 0) {
      const v = this.view, dx = x - v.x, dz = z - v.z;
      return {
        x: v.w / 2 + v.s * (this.c * dx + this.s * dz),
        y: v.h / 2 + v.s * ((this.s * dx - this.c * dz) * this.rise - height * this.lift),
      };
    }
    delta(dx, dy) {
      dy /= this.rise;
      return { x: (this.c * dx + this.s * dy) / this.view.s, z: (this.s * dx - this.c * dy) / this.view.s };
    }
    plane(ctx, x, z, angle = 0, scale = 1, height = 0) {
      const v = this.view, p = this.point(x, z, height);
      const k = v.s * v.dpr * scale;
      const a = Math.cos(this.yaw + angle) * k, b = Math.sin(this.yaw + angle) * k;
      ctx.setTransform(a, b * this.rise, -b, a * this.rise, p.x * v.dpr, p.y * v.dpr);
    }
  }

  // Bevels catch the key light along armour edges. The meshes span
  // [-.5,.5] on each axis. The GPU reuses each mesh for every posed part.
  function geometry(kind, detail) {
    const vertices = [];
    function triangle(a, b, c) {
      const u = b.map((x, i) => x - a[i]), v = c.map((x, i) => x - a[i]);
      const n = [u[1]*v[2]-u[2]*v[1], u[2]*v[0]-u[0]*v[2], u[0]*v[1]-u[1]*v[0]];
      if (Math.hypot(...n) < 1e-8) return;
      for (const p of [a,b,c]) vertices.push(...p, ...n);
    }
    if (kind === 'shell') {
      // Loft the Blender armour profile from the narrow lip to the cropped tail.
      // Each station gives depth, half-width, floor and crown.
      const stations = [[-.5,.23,-.4,-.08],[-.31,.44,-.5,.28],[.16,.5,-.48,.5],[.5,.36,-.37,.29]];
      const section = detail
        ? [[-.78,0],[.78,0],[1,.24],[.97,.7],[.63,1],[-.63,1],[-.97,.7],[-1,.24]]
        : [[-1,0],[1,0],[.63,1],[-.63,1]];
      const rings = stations.map(([d,w,low,high]) =>
        section.map(([x,t]) => [x*w,d,low+t*(high-low)]));
      for (let k=1; k<rings.length; k++) {
        const a=rings[k-1], b=rings[k];
        for (let i=0; i<a.length; i++) {
          const j=(i+1)%a.length;
          triangle(a[i],b[i],b[j]);
          triangle(a[i],b[j],a[j]);
        }
      }
      const front=rings[0], rear=rings[rings.length-1];
      for (let i=1; i<section.length-1; i++) {
        triangle(front[0],front[i],front[i+1]);
        triangle(rear[0],rear[i+1],rear[i]);
      }
      return new Float32Array(vertices);
    }
    if (kind === 'keel') {
      // A pointed forebody with a raised spine and swept chines.
      const nose=[0,-.5,-.22], peak=[0,-.14,.5], tail=[0,.5,.39], base=[0,.5,-.5];
      for (const side of [-1,1]) {
        const cheek=[side*.21,-.24,.13], wing=[side*.5,.45,.04], aft=[side*.37,.5,-.26];
        const facet=(a,b,c)=>side>0 ? triangle(a,b,c) : triangle(a,c,b);
        facet(nose,cheek,peak);
        facet(peak,cheek,wing);
        facet(peak,wing,tail);
        facet(nose,wing,cheek);
        facet(nose,aft,wing);
        facet(nose,base,aft);
        facet(tail,wing,aft);
        facet(tail,aft,base);
      }
      return new Float32Array(vertices);
    }
    const box = kind === 'box' || kind === 'wedge', sphere = kind === 'ball';
    const sides = detail ? 12 : 6, steps = detail ? 8 : 4;
    const outline = !box ? Array.from({length:sides}, (_, i) => [Math.cos(i*2*Math.PI/sides),Math.sin(i*2*Math.PI/sides)])
      : detail ? [[-.8,-1],[.8,-1],[1,-.8],[1,.8],[.8,1],[-.8,1],[-1,.8],[-1,-.8]]
      : [[-1,-1],[1,-1],[1,1],[-1,1]];
    const rings = sphere ? Array.from({length:steps+1}, (_, i) => [-Math.cos(i*Math.PI/steps),Math.sin(i*Math.PI/steps)])
      : box && detail ? [[-1,.89],[-.82,1],[.82,1],[1,.89]] : [[-1,1],[1,kind === 'cone' ? .4 : 1]];
    let prev;
    for (const [h,r] of rings) {
      const ring = outline.map(([x,d]) => {
        const taper = kind === 'wedge' ? .725 + .275*d*r : 1;
        return [x*r*.5*taper,d*r*.5,h*.5*taper];
      });
      for (let i = 0; i < ring.length; i++) {
        const j = (i+1) % ring.length;
        if (prev) {
          triangle(prev[i],prev[j],ring[j]);
          triangle(prev[i],ring[j],ring[i]);
        }
        const center = [0,0,h*(kind === 'wedge' ? .3625 : .5)];
        if (!sphere && h === -1) triangle(center,ring[j],ring[i]);
        if (!sphere && h === 1) triangle(center,ring[i],ring[j]);
      }
      prev = ring;
    }
    return new Float32Array(vertices);
  }

  // Bounds use the same vertices as the GPU. A part's enclosing box would
  // overestimate sloped armour, tilted cylinders and swept wings.
  const supports = new Map();
  function supportPoints(kind, detail) {
    const key = kind + detail;
    if (!supports.has(key)) {
      const mesh = geometry(kind,detail), seen = new Set(), points = [];
      for (let i=0; i<mesh.length; i+=6) {
        const xyz = mesh.subarray(i,i+3), id = xyz.join();
        if (!seen.has(id)) points.push(...xyz);
        seen.add(id);
      }
      supports.set(key,points);
    }
    return supports.get(key);
  }

  const vertex = `#version 300 es
    layout(location=0) in vec3 position;
    layout(location=1) in vec3 normal;
    layout(location=2) in mat4x3 model;
    layout(location=6) in vec4 paint;
    layout(location=7) in vec4 effect;
    uniform vec4 lens, camera;
    uniform bool shadow, panel;
    out vec4 shade;
    out vec3 cut;
    out vec2 face;
    out vec3 world;
    out float response;
    void main() {
      vec3 p = model * vec4(position, 1.);
      world = p;
      face = vec2(0.);
      response = 0.;
      cut = vec3(p.z, p.x-p.y-effect.z, effect.w-(p.x-p.y));
      float c = camera.x, s = camera.y, rise = camera.z, lift = camera.w;
      if (shadow) p = vec3(p.xy + vec2(.32,.24)*p.z, 0.);
      vec2 rel = p.xy - lens.xy;
      float across = dot(rel, vec2(c,-s));
      float back = dot(rel, vec2(s,c));
      float up = p.z*lift - back*rise;
      gl_Position = vec4(vec2(across,up)*lens.zw, shadow ? .99 : -(back*lift+p.z*rise)/4096., 1.);
      if (shadow) {
        shade = vec4(.012,.022,.036,.46)*paint.a;
        return;
      }
      mat3 m = mat3(model);
      // Face-local coordinates for recessed seams on the large flat plates.
      vec3 axis = abs(normalize(normal));
      if (panel && max(max(axis.x,axis.y),axis.z) > .999) {
        face = axis.x > .99 ? position.yz : axis.y > .99 ? position.xz : position.xy;
      }
      // Inverse transpose up to a positive scale, including the root's
      // three independent size corrections and any rotated child joints.
      vec3 n = normalize(cross(m[1],m[2])*normal.x + cross(m[2],m[0])*normal.y
                       + cross(m[0],m[1])*normal.z);
      vec3 eye = vec3(s*lift,c*lift,rise);
      vec3 sun = normalize(vec3(-.55,-.45,1.));
      float key = max(0.,dot(n,sun));
      response = (.2+.8*key)*(1.-effect.x);
      float rim = pow(1.-abs(clamp(dot(n,eye),-1.,1.)),3.);
      float spec = pow(max(dot(n,normalize(sun+eye)),0.),20.);
      vec3 fill = mix(vec3(.19,.23,.30),vec3(.52,.60,.69),.5+.5*n.z);
      vec3 color = paint.rgb * (fill + key*vec3(.52,.47,.39));
      color *= .96 + .09*position.z;
      color += vec3(.14,.21,.30)*rim + .17*spec;
      color = mix(color,paint.rgb*1.14+.1,effect.x);
      color = mix(color,vec3(1.,.94,.82),effect.y*.7);
      shade = vec4(min(color,vec3(1.))*paint.a,paint.a);
    }`;
  const fragment = `#version 300 es
    precision highp float;
    in vec4 shade;
    in vec3 cut;
    in vec2 face;
    in vec3 world;
    in float response;
    uniform highp sampler2DShadow sunDepth;
    uniform vec3 lightView;
    out vec4 pixel;
    void main() {
      if (min(cut.x,min(cut.y,cut.z)) < 0.) discard;
      vec3 rgb = shade.rgb;
      vec2 fw = fwidth(face);
      if (max(fw.x,fw.y)<.025 && max(fw.x,fw.y)>0.) {
        vec2 uv = abs(face);
        float edge = max(uv.x,uv.y);
        float seam = 1.-smoothstep(.002,.011,abs(edge-.346));
        float bolt = 1.-smoothstep(.011,.026,length(uv-vec2(.294)));
        rgb *= 1.-(.29*seam+.47*bolt)*(1.-smoothstep(.009,.025,max(fw.x,fw.y)));
      }
      if (response > 0. && lightView.z > 0.) {
        vec2 uv = .5+(world.xy+world.z*vec2(.32,.24)-lightView.xy)*lightView.z;
        if (all(lessThan(abs(uv-.5),vec2(.499)))) {
          float lit = texture(sunDepth,vec3(uv,.5-world.z/512.));
          rgb *= 1.-(1.-lit)*response*vec3(.43,.36,.29);
        }
      }
      pixel = vec4(rgb,shade.a);
    }`;

  // Column-major affine transforms. Model-space axes are right, back, up.
  function transform(out, parent, x,d,h, yaw,pitch,roll) {
    const c = Math.cos(yaw), s = Math.sin(yaw);
    const a = Math.cos(pitch), b = Math.sin(pitch);
    const u = Math.cos(roll), v = Math.sin(roll);
    for (let i=0; i<3; i++) {
      const X=parent[i], D=parent[i+3], H=parent[i+6];
      const right=X*c+D*s, back=D*c-X*s, up=H*a-back*b;
      out[i] = right*u-up*v;
      out[i+3] = back*a+H*b;
      out[i+6] = right*v+up*u;
      out[i+9] = parent[i+9]+X*x+D*d+H*h;
    }
  }

  const stride = 20;
  class Batch {
    constructor() {
      this.data = new Float32Array(stride * 256);
      this.count = 0;
    }
    add(mat,w,d,h,color,rig) {
      const offset = stride * this.count++;
      if (offset === this.data.length) {
        const larger = new Float32Array(offset*2);
        larger.set(this.data);
        this.data = larger;
      }
      const a = this.data;
      for (let i=0; i<3; i++) {
        a[offset+i] = mat[i]*w;
        a[offset+i+3] = mat[i+3]*d;
        a[offset+i+6] = mat[i+6]*h;
        a[offset+i+9] = mat[i+9];
      }
      const hex = typeof color === 'string' && color.startsWith('#') ? color.slice(1) : '7f8691';
      const rgb = parseInt(hex,16) || 0x7f8691;
      a[offset+12] = (rgb >> 16) / 255;
      a[offset+13] = ((rgb >> 8) & 255) / 255;
      a[offset+14] = (rgb & 255) / 255;
      a[offset+15] = rig.alpha;
      a[offset+16] = +(color === rig.colors.glow || color === rig.colors.ice || color === rig.colors.hot);
      a[offset+17] = rig.hurt;
      a[offset+18] = Math.max(-1e6,rig.clip?.[0] ?? -1e6);
      a[offset+19] = Math.min(1e6,rig.clip?.[1] ?? 1e6);
    }
    init(gl, kind) {
      this.vao = gl.createVertexArray();
      gl.bindVertexArray(this.vao);
      const mesh = geometry(kind,this.detail);
      this.vertices = mesh.length/6;
      gl.bindBuffer(gl.ARRAY_BUFFER,gl.createBuffer());
      gl.bufferData(gl.ARRAY_BUFFER,mesh,gl.STATIC_DRAW);
      for (let i=0; i<2; i++) {
        gl.enableVertexAttribArray(i);
        gl.vertexAttribPointer(i,3,gl.FLOAT,false,24,12*i);
      }
      this.buffer = gl.createBuffer();
      gl.bindBuffer(gl.ARRAY_BUFFER,this.buffer);
      for (let i=2; i<8; i++) {
        gl.enableVertexAttribArray(i);
        gl.vertexAttribPointer(i,i<6 ? 3 : 4,gl.FLOAT,false,stride*4,i===7 ? 64 : (i-2)*12);
        gl.vertexAttribDivisor(i,1);
      }
    }
    draw(gl) {
      if (!this.count) return;
      gl.bindVertexArray(this.vao);
      gl.drawArraysInstanced(gl.TRIANGLES,0,this.vertices,this.count);
    }
  }

  class Rig {
    constructor() {
      this.stack = [new Float64Array(12)];
      this.part = new Float64Array(12);
      this.batches = [];
      for (const kind of ['box','wedge','keel','cyl','cone','ball','shell']) {
        const levels = [new Batch(),new Batch()];
        for (const [i,batch] of levels.entries()) {
          batch.kind = kind;
          batch.detail = Boolean(i);
          this.batches.push(batch);
        }
        this[kind] = (x,d,h,w,length,height,color,yaw=0,pitch=0,roll=0) => {
          if (!(w > 0 && length > 0 && height > 0)) return;
          transform(this.part,this.stack[this.depth],x,d,h,yaw,pitch,roll);
          levels[+this.detail].add(this.part,w,length,height,color,this);
        };
      }
    }
    clear() {
      for (const batch of this.batches) batch.count=0;
    }
    // World-space extents of the posed model. As in the shader, d = -z.
    bounds() {
      let low=Infinity, high=-Infinity, radius2=0;
      let minX=Infinity, maxX=-Infinity, minD=Infinity, maxD=-Infinity;
      for (const batch of this.batches) {
        if (!batch.count) continue;
        const a=batch.data, points=supportPoints(batch.kind,batch.detail);
        for (let i=0; i<batch.count*stride; i+=stride) {
          for (let k=0; k<points.length; k+=3) {
            const x=points[k], d=points[k+1], h=points[k+2];
            const X=a[i+9]+a[i]*x+a[i+3]*d+a[i+6]*h;
            const D=a[i+10]+a[i+1]*x+a[i+4]*d+a[i+7]*h;
            const H=a[i+11]+a[i+2]*x+a[i+5]*d+a[i+8]*h;
            minX=Math.min(minX,X); maxX=Math.max(maxX,X);
            minD=Math.min(minD,D); maxD=Math.max(maxD,D);
            low=Math.min(low,H); high=Math.max(high,H);
            radius2=Math.max(radius2,X*X+D*D);
          }
        }
      }
      if (high < low) return {minX:0,maxX:0,minD:0,maxD:0,low:0,high:0,radius:0};
      return {minX,maxX,minD,maxD,low,high,radius:Math.sqrt(radius2)};
    }
    start(p,colors,x,z,h,yaw,scale,detail,alpha=1,clip=null,axes=null) {
      this.depth = 0;
      const c = Math.cos(yaw)*scale, s = Math.sin(yaw)*scale;
      this.stack[0].set([c,s,0, -s,c,0, 0,0,scale, x,-z,h]);
      if (axes) {
        const a=this.stack[0];
        a[0]*=axes.x; a[1]*=axes.x;
        a[3]*=axes.d; a[4]*=axes.d;
        a[8]*=axes.h;
      }
      this.alpha = alpha;
      this.clip = clip;
      this.detail = detail;
      this.colors = colors;
      this.hurt = p.hurt || 0;
      this.move = Math.min(1,Math.abs(p.speed)/4);
      const ease = (t) => (typeof Sprites !== 'undefined' && typeof Sprites.ease === 'function')
        ? Sprites.ease(t)
        : Math.max(0, Math.min(1, t));
      this.kick = p.fireAge < .06 ? p.fireAge/.06 : 1-ease((p.fireAge-.06)/.42);
      this.fireAge = p.fireAge;
      this.flash = this.flare(.14);
    }
    // A shot starts at the muzzle. Its flash grows over the first 20 ms,
    // so a shot released on tick 1 has no footprint in the opening pose.
    flare(duration) {
      const ease = (t) => (typeof Sprites !== 'undefined' && typeof Sprites.ease === 'function')
        ? Sprites.ease(t)
        : Math.max(0, Math.min(1, t));
      return ease(this.fireAge/.02)*Math.max(0,1-this.fireAge/duration);
    }
    group(x,d,h,yaw,pitch,roll,draw,scale=1) {
      const parent = this.stack[this.depth++];
      const next = this.stack[this.depth] ||= new Float64Array(12);
      transform(next,parent,x,d,h,yaw,pitch,roll);
      if (scale !== 1) for (let i=0; i<9; i++) next[i] *= scale;
      draw();
      this.depth--;
    }
    rod(x,d,h,X,D,H,diameter,color) {
      const dx=X-x, dd=D-d, dh=H-h;
      const length = Math.hypot(dx,dd,dh);
      if (length < .0001) return;
      this.cyl((x+X)/2,(d+D)/2,(h+H)/2,diameter,diameter,length,color,
        Math.atan2(dx,-dd),Math.atan2(Math.hypot(dx,dd),dh));
    }
  }

  function link(gl,vert,frag) {
    const program = gl.createProgram();
    for (const [type,src] of [[gl.VERTEX_SHADER,vert],[gl.FRAGMENT_SHADER,frag]]) {
      const shader = gl.createShader(type);
      gl.shaderSource(shader,src);
      gl.compileShader(shader);
      if (!gl.getShaderParameter(shader,gl.COMPILE_STATUS)) throw new Error(gl.getShaderInfoLog(shader));
      gl.attachShader(program,shader);
      gl.deleteShader(shader);
    }
    gl.linkProgram(program);
    if (!gl.getProgramParameter(program,gl.LINK_STATUS)) throw new Error(gl.getProgramInfoLog(program));
    return program;
  }

  // A depth-only pass in the light's projection gives raised plates and
  // moving joints their own shadows at inspection distances.
  function sunlight(gl) {
    const size=1024;
    const program=link(gl,`#version 300 es
      layout(location=0) in vec3 position;
      layout(location=2) in mat4x3 model;
      layout(location=7) in vec4 effect;
      uniform vec3 lightView;
      out vec3 cut;
      void main() {
        vec3 p=model*vec4(position,1.);
        cut=vec3(p.z,p.x-p.y-effect.z,effect.w-(p.x-p.y));
        gl_Position=vec4((p.xy+vec2(.32,.24)*p.z-lightView.xy)*2.*lightView.z,-p.z/256.,1.);
      }`,`#version 300 es
      precision highp float;
      in vec3 cut;
      void main() {
        if (min(cut.x,min(cut.y,cut.z)) < 0.) discard;
      }`);
    const lightView=gl.getUniformLocation(program,'lightView');
    const depth=gl.createTexture();
    gl.bindTexture(gl.TEXTURE_2D,depth);
    gl.texStorage2D(gl.TEXTURE_2D,1,gl.DEPTH_COMPONENT24,size,size);
    gl.texParameteri(gl.TEXTURE_2D,gl.TEXTURE_MIN_FILTER,gl.LINEAR);
    gl.texParameteri(gl.TEXTURE_2D,gl.TEXTURE_COMPARE_MODE,gl.COMPARE_REF_TO_TEXTURE);
    const fb=gl.createFramebuffer();
    gl.bindFramebuffer(gl.FRAMEBUFFER,fb);
    gl.framebufferTexture2D(gl.FRAMEBUFFER,gl.DEPTH_ATTACHMENT,gl.TEXTURE_2D,depth,0);
    gl.drawBuffers([gl.NONE]);
    gl.readBuffer(gl.NONE);
    gl.bindFramebuffer(gl.FRAMEBUFFER,null);
    return (batches,x,d,scale)=>{
      gl.useProgram(program);
      gl.uniform3f(lightView,x,d,scale);
      gl.bindFramebuffer(gl.FRAMEBUFFER,fb);
      gl.viewport(0,0,size,size);
      gl.clear(gl.DEPTH_BUFFER_BIT);
      gl.frontFace(gl.CCW);
      gl.enable(gl.POLYGON_OFFSET_FILL);
      gl.polygonOffset(1.5,4);
      for (const b of batches) b.draw(gl);
      gl.disable(gl.POLYGON_OFFSET_FILL);
      gl.bindFramebuffer(gl.FRAMEBUFFER,null);
    };
  }

  function renderer(onLoss) {
    const canvas = document.createElement('canvas');
    const gl = canvas.getContext('webgl2', {alpha:true,antialias:true});
    if (!gl) throw new Error('WebGL 2 unavailable');
    canvas.addEventListener('webglcontextlost',onLoss);
    const light = sunlight(gl);
    const program = link(gl,vertex,fragment);
    gl.useProgram(program);
    const lens = gl.getUniformLocation(program,'lens'), camera = gl.getUniformLocation(program,'camera');
    const shadow = gl.getUniformLocation(program,'shadow');
    const panel = gl.getUniformLocation(program,'panel');
    const lightView = gl.getUniformLocation(program,'lightView');
    const rig = new Rig();
    for (const batch of rig.batches) batch.init(gl,batch.kind);
    gl.enable(gl.DEPTH_TEST);
    gl.enable(gl.CULL_FACE);
    return {
      rig,
      paint(ctx,cam) {
        const {w,h,x,z,s,dpr} = cam.view;
        const width = Math.round(w*dpr), height = Math.round(h*dpr);
        if (canvas.width !== width || canvas.height !== height) {
          canvas.width = width;
          canvas.height = height;
        }
        gl.clear(gl.COLOR_BUFFER_BIT | gl.DEPTH_BUFFER_BIT);
        gl.uniform4f(lens,x,-z,2*s/w,2*s/h);
        gl.uniform4f(camera,cam.c,cam.s,cam.rise,cam.lift);
        for (const b of rig.batches) {
          if (!b.count) continue;
          gl.bindBuffer(gl.ARRAY_BUFFER,b.buffer);
          gl.bufferData(gl.ARRAY_BUFFER,b.data,gl.STREAM_DRAW,0,b.count*stride);
        }
        const scale = s>4 ? .8*s/Math.max(w,h/cam.rise) : 0;
        if (scale) light(rig.batches,x,-z,scale);
        gl.viewport(0,0,width,height);
        gl.useProgram(program);
        gl.uniform3f(lightView,x,-z,scale);
        gl.frontFace(gl.CW);
        // Equal shadow depth takes the union of all projected silhouettes.
        for (const pass of [1,0]) {
          gl.uniform1i(shadow,pass);
          for (const b of rig.batches) {
            gl.uniform1i(panel,b.detail && b.kind==='box');
            b.draw(gl);
          }
        }
        ctx.setTransform(1,0,0,1,0,0);
        ctx.drawImage(canvas,0,0);
        rig.clear();
      },
    };
  }
  return {Camera, Rig, renderer};
})();
