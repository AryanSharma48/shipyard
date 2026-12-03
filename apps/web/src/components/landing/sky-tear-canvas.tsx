import { useEffect, useRef, useState } from 'react';
import { SKY_TEAR_ASSETS } from './sky-tear-assets';

interface SkyTearCanvasProps {
  mode: 'hero' | 'night';
  showHand?: boolean;
  className?: string;
  onFirstMove?: () => void;
}

interface TearRecord {
  x: number;
  y: number;
  createdAt: number;
  duration: number;
  maxRadius: number;
}

interface TextureSlot {
  tex: WebGLTexture;
  aspect: number;
  loaded: boolean;
}

const MAX_TEARS = 18;

const VERTEX_SHADER = `
attribute vec2 a_pos;
varying vec2 v_uv;
void main() {
  v_uv = a_pos * 0.5 + 0.5;
  gl_Position = vec4(a_pos, 0.0, 1.0);
}
`;

const FRAGMENT_SHADER = `
#ifdef GL_FRAGMENT_PRECISION_HIGH
precision highp float;
#else
precision mediump float;
#endif

varying vec2 v_uv;

uniform sampler2D u_sky;
uniform sampler2D u_under;
uniform sampler2D u_hand;

uniform vec2 u_resolution;
uniform float u_aspect;
uniform float u_time;
uniform float u_open;
uniform float u_mode;
uniform float u_showHand;
uniform vec2 u_pointer;
uniform vec3 u_live;
uniform vec4 u_tears[${MAX_TEARS}];

uniform float u_skyAspect;
uniform float u_underAspect;

float hash21(vec2 p) {
  p = fract(p * vec2(123.34, 456.21));
  p += dot(p, p + 45.32);
  return fract(p.x * p.y);
}

float noise2(vec2 p) {
  vec2 i = floor(p);
  vec2 f = fract(p);
  vec2 u = f * f * (3.0 - 2.0 * f);
  float a = hash21(i);
  float b = hash21(i + vec2(1.0, 0.0));
  float c = hash21(i + vec2(0.0, 1.0));
  float d = hash21(i + vec2(1.0, 1.0));
  return mix(mix(a, b, u.x), mix(c, d, u.x), u.y);
}

float smax(float a, float b, float k) {
  float h = clamp(0.5 + 0.5 * (b - a) / k, 0.0, 1.0);
  return mix(a, b, h) + k * h * (1.0 - h);
}

vec2 coverUv(vec2 uv, float viewAspect, float imgAspect, float zoom) {
  vec2 c = uv - 0.5;
  if (viewAspect > imgAspect) {
    c.y *= imgAspect / viewAspect;
  } else {
    c.x *= viewAspect / imgAspect;
  }
  return c / zoom + 0.5;
}

vec4 sampleHand(vec2 p, vec2 handCenter, float handSize) {
  vec2 huv = (p - handCenter) / handSize + 0.5;
  if (huv.x < 0.0 || huv.x > 1.0 || huv.y < 0.0 || huv.y > 1.0) {
    return vec4(0.0);
  }
  vec4 tex = texture2D(u_hand, huv);
  float wristFade = smoothstep(0.08, 0.56, length(vec2(1.0, 1.0) - huv));
  return vec4(tex.rgb, tex.a * wristFade);
}

void main() {
  vec2 p = vec2((v_uv.x - 0.5) * u_aspect, v_uv.y - 0.5);
  vec2 holeCenter = vec2(0.0, -0.03);

  float baseField;
  if (u_mode < 0.5) {
    if (u_open <= 0.001) {
      baseField = -1.0;
    } else {
      vec2 hp = p - holeCenter;
      hp.x /= 0.86;
      float baseNoise =
        (0.65 * (noise2(p * 4.5 + 1.7) * 2.0 - 1.0) +
         0.35 * (noise2(p * 9.0 + 8.3) * 2.0 - 1.0)) * 0.08;
      float r = 0.235 * u_open;
      baseField = (r - length(hp)) + baseNoise * smoothstep(0.0, 0.25, u_open) -
        (1.0 - smoothstep(0.0, 0.12, u_open)) * 0.25;
    }
  } else {
    float splitX = mix(0.5 * u_aspect + 0.35, 0.10 * u_aspect, u_open);
    float splitNoise =
      (0.68 * (noise2(vec2(p.y * 2.8 + 4.1, 1.9)) * 2.0 - 1.0) +
       0.32 * (noise2(vec2(p.y * 6.4 + 11.2, 5.3)) * 2.0 - 1.0)) * 0.17;
    baseField = (p.x - (splitX - p.y * 0.10)) + splitNoise * smoothstep(0.0, 0.2, u_open);
  }

  float tearsField = -1.0;
  for (int i = 0; i < ${MAX_TEARS}; i++) {
    vec4 t = u_tears[i];
    if (t.z > 0.0005) {
      float tf = t.z - length(p - t.xy);
      tearsField = smax(tearsField, tf, 0.045);
    }
  }
  if (u_live.z > 0.0005) {
    float lf = u_live.z - length(p - u_live.xy);
    tearsField = smax(tearsField, lf, 0.045);
  }

  float field = smax(baseField, tearsField, 0.045);

  float edgeNoise =
    0.05  * (noise2(p * 13.0  + 3.1)  * 2.0 - 1.0) +
    0.022 * (noise2(p * 42.0  + 17.7) * 2.0 - 1.0) +
    0.006 * (noise2(p * 120.0 + 51.3) * 2.0 - 1.0);
  field += edgeNoise;

  float aa = max(0.0022, 1.4 / max(u_resolution.y, 1.0));
  float holeMask = smoothstep(-aa, aa, field);

  // Sky paper texture: cover-fitted, zoomed 6%, 2-min drift, slow 0.6% flow, +0.6% pointer
  vec2 skyFlow = vec2(
    noise2(v_uv * 2.5 + vec2(u_time * 0.035, 1.2)) - 0.5,
    noise2(v_uv * 2.5 + vec2(4.7, u_time * 0.03)) - 0.5
  ) * 0.006;
  float driftX = sin(u_time * 0.0523599) * 0.012;
  vec2 skyUv = coverUv(v_uv, u_aspect, u_skyAspect, 1.06) +
    vec2(driftX, 0.0) + skyFlow + u_pointer * 0.006;
  vec3 skyCol = texture2D(u_sky, clamp(skyUv, 0.001, 0.999)).rgb;

  // Under texture (painting or night sky): cover-fitted, zoomed 10%, opposite 1.6% pointer
  vec2 underUv = coverUv(v_uv, u_aspect, u_underAspect, 1.10) - u_pointer * 0.016;
  vec3 underCol = texture2D(u_under, clamp(underUv, 0.001, 0.999)).rgb;
  float underShadow = mix(0.42, 1.0, smoothstep(0.0, 0.075, max(0.0, field)));
  underCol *= underShadow;

  // Paper edge: variable white core (0.007 - 0.023) + lifted lip shadow & subtle highlight
  float d = -field;
  float coreW = mix(0.007, 0.023, noise2(p * 28.0 + 7.4));
  float coreMask = (1.0 - holeMask) * (1.0 - smoothstep(coreW - aa * 1.4, coreW + aa * 1.4, d));

  float fibre = (noise2(p * 190.0 + 2.3) - 0.5) * 0.065;
  float rimDark = mix(0.84, 1.0, smoothstep(0.0, 0.0045, max(0.0, d)));
  vec3 coreCol = vec3(0.984, 0.980, 0.965) * (1.0 + fibre) * rimDark;

  float lipD = max(0.0, d - coreW);
  float lipShadow = (1.0 - smoothstep(0.0, 0.05, lipD)) * 0.13;
  float lipHighlight = exp(-lipD * 140.0) * 0.085;
  vec3 paperCol = skyCol * (1.0 - lipShadow) + lipHighlight;
  paperCol = mix(paperCol, coreCol, coreMask);

  vec3 col = mix(paperCol, underCol, holeMask);

  // Hand composite in hero mode
  if (u_mode < 0.5 && u_showHand > 0.5) {
    float handReveal = smoothstep(0.46, 0.98, u_open);
    if (handReveal > 0.001) {
      float dropY = (1.0 - handReveal) * 0.05;
      vec2 handCenter = holeCenter + vec2(0.045, -0.165 + dropY);
      float handSize = 0.5;

      // Soft offset shadow onto the paper sky outside the hole
      vec2 shadowOffset = vec2(-0.015, -0.022);
      float s0 = sampleHand(p - shadowOffset, handCenter, handSize).a;
      float s1 = sampleHand(p - shadowOffset + vec2(0.012, 0.0), handCenter, handSize).a;
      float s2 = sampleHand(p - shadowOffset + vec2(-0.012, 0.0), handCenter, handSize).a;
      float s3 = sampleHand(p - shadowOffset + vec2(0.0, 0.012), handCenter, handSize).a;
      float s4 = sampleHand(p - shadowOffset + vec2(0.0, -0.012), handCenter, handSize).a;
      float shadowAlpha = (s0 * 0.36 + (s1 + s2 + s3 + s4) * 0.16) * (1.0 - holeMask) * handReveal;
      col *= (1.0 - shadowAlpha * 0.42);

      vec4 handSample = sampleHand(p, handCenter, handSize);
      float handShade = mix(1.0, 0.62, holeMask);
      vec3 handCol = handSample.rgb * handShade;
      col = mix(col, handCol, handSample.a * handReveal);
    }
  }

  // Animated film grain (±0.9%)
  float grain = (hash21(gl_FragCoord.xy + fract(u_time * 37.0) * 100.0) - 0.5) * 0.018;
  col += grain;

  gl_FragColor = vec4(clamp(col, 0.0, 1.0), 1.0);
}
`;

function compileShader(gl: WebGLRenderingContext, type: number, source: string): WebGLShader | null {
  const shader = gl.createShader(type);
  if (!shader) return null;
  gl.shaderSource(shader, source);
  gl.compileShader(shader);
  if (!gl.getShaderParameter(shader, gl.COMPILE_STATUS)) {
    gl.deleteShader(shader);
    return null;
  }
  return shader;
}

function createProgram(gl: WebGLRenderingContext): WebGLProgram | null {
  const vs = compileShader(gl, gl.VERTEX_SHADER, VERTEX_SHADER);
  const fs = compileShader(gl, gl.FRAGMENT_SHADER, FRAGMENT_SHADER);
  if (!vs || !fs) {
    if (vs) gl.deleteShader(vs);
    if (fs) gl.deleteShader(fs);
    return null;
  }
  const program = gl.createProgram();
  if (!program) return null;
  gl.attachShader(program, vs);
  gl.attachShader(program, fs);
  gl.linkProgram(program);
  gl.deleteShader(vs);
  gl.deleteShader(fs);
  if (!gl.getProgramParameter(program, gl.LINK_STATUS)) {
    gl.deleteProgram(program);
    return null;
  }
  return program;
}

function createPlaceholderTexture(gl: WebGLRenderingContext, r: number, g: number, b: number, a: number): WebGLTexture | null {
  const tex = gl.createTexture();
  if (!tex) return null;
  gl.bindTexture(gl.TEXTURE_2D, tex);
  gl.texParameteri(gl.TEXTURE_2D, gl.TEXTURE_WRAP_S, gl.CLAMP_TO_EDGE);
  gl.texParameteri(gl.TEXTURE_2D, gl.TEXTURE_WRAP_T, gl.CLAMP_TO_EDGE);
  gl.texParameteri(gl.TEXTURE_2D, gl.TEXTURE_MIN_FILTER, gl.LINEAR);
  gl.texParameteri(gl.TEXTURE_2D, gl.TEXTURE_MAG_FILTER, gl.LINEAR);
  gl.texImage2D(
    gl.TEXTURE_2D,
    0,
    gl.RGBA,
    1,
    1,
    0,
    gl.RGBA,
    gl.UNSIGNED_BYTE,
    new Uint8Array([r, g, b, a]),
  );
  return tex;
}

function easeOutQuartOvershoot(t: number): number {
  const c = Math.max(0, Math.min(1, t));
  const q = 1 - Math.pow(1 - c, 4);
  return q + Math.sin(c * Math.PI) * (1 - c) * 0.05;
}

function easeOutQuart(t: number): number {
  const c = Math.max(0, Math.min(1, t));
  return 1 - Math.pow(1 - c, 4);
}

function smoothstep(edge0: number, edge1: number, x: number): number {
  const t = Math.max(0, Math.min(1, (x - edge0) / (edge1 - edge0)));
  return t * t * (3 - 2 * t);
}

export function SkyTearCanvas({ mode, showHand = true, className, onFirstMove }: SkyTearCanvasProps) {
  const canvasRef = useRef<HTMLCanvasElement | null>(null);
  const [ready, setReady] = useState(false);

  const stateRef = useRef({
    tears: [] as TearRecord[],
    liveActive: false,
    liveX: 0,
    liveY: 0,
    liveRadius: 0,
    lastTrailX: 0,
    lastTrailY: 0,
    hasTrailSeed: false,
    targetPointerX: 0,
    targetPointerY: 0,
    pointerX: 0,
    pointerY: 0,
    firstMoveSent: false,
    aspect: 16 / 9,
    inView: true,
    texturesReady: false,
    openStartMs: null as number | null,
    openValue: 0,
  });

  const onFirstMoveRef = useRef(onFirstMove);
  onFirstMoveRef.current = onFirstMove;

  useEffect(() => {
    const canvas = canvasRef.current;
    if (!canvas) return;

    let gl: WebGLRenderingContext | null = null;
    try {
      gl = canvas.getContext('webgl', {
        alpha: false,
        antialias: true,
        powerPreference: 'high-performance',
      });
    } catch {
      gl = null;
    }
    if (!gl) return;

    const program = createProgram(gl);
    if (!program) return;

    const quadBuffer = gl.createBuffer();
    gl.bindBuffer(gl.ARRAY_BUFFER, quadBuffer);
    gl.bufferData(
      gl.ARRAY_BUFFER,
      new Float32Array([-1, -1, 1, -1, -1, 1, -1, 1, 1, -1, 1, 1]),
      gl.STATIC_DRAW,
    );

    const aPos = gl.getAttribLocation(program, 'a_pos');
    const uSky = gl.getUniformLocation(program, 'u_sky');
    const uUnder = gl.getUniformLocation(program, 'u_under');
    const uHand = gl.getUniformLocation(program, 'u_hand');
    const uResolution = gl.getUniformLocation(program, 'u_resolution');
    const uAspect = gl.getUniformLocation(program, 'u_aspect');
    const uTime = gl.getUniformLocation(program, 'u_time');
    const uOpen = gl.getUniformLocation(program, 'u_open');
    const uMode = gl.getUniformLocation(program, 'u_mode');
    const uShowHand = gl.getUniformLocation(program, 'u_showHand');
    const uPointer = gl.getUniformLocation(program, 'u_pointer');
    const uLive = gl.getUniformLocation(program, 'u_live');
    const uTears = gl.getUniformLocation(program, 'u_tears[0]');
    const uSkyAspect = gl.getUniformLocation(program, 'u_skyAspect');
    const uUnderAspect = gl.getUniformLocation(program, 'u_underAspect');

    const skyTex = createPlaceholderTexture(gl, 108, 174, 240, 255);
    const underTex = createPlaceholderTexture(gl, 20, 24, 34, 255);
    const handTex = createPlaceholderTexture(gl, 0, 0, 0, 0);
    if (!skyTex || !underTex || !handTex) return;

    const slots: Record<'sky' | 'under' | 'hand', TextureSlot> = {
      sky: { tex: skyTex, aspect: 16 / 9, loaded: false },
      under: { tex: underTex, aspect: 16 / 9, loaded: false },
      hand: { tex: handTex, aspect: 1, loaded: mode === 'night' || !showHand },
    };

    const reducedMotion =
      typeof window !== 'undefined' &&
      typeof window.matchMedia === 'function' &&
      window.matchMedia('(prefers-reduced-motion: reduce)').matches;

    if (reducedMotion) {
      stateRef.current.openValue = 1;
    }

    let disposed = false;
    let rafId = 0;
    const tearArray = new Float32Array(MAX_TEARS * 4);
    const startMs = performance.now();

    const syncSize = () => {
      const rect = canvas.getBoundingClientRect();
      const dpr = Math.min(window.devicePixelRatio || 1, 1.5);
      const width = Math.max(1, Math.round(rect.width * dpr));
      const height = Math.max(1, Math.round(rect.height * dpr));
      if (canvas.width !== width || canvas.height !== height) {
        canvas.width = width;
        canvas.height = height;
      }
      stateRef.current.aspect = width / height;
    };

    const renderFrame = (nowMs: number) => {
      if (disposed || !gl) return;
      const st = stateRef.current;
      const elapsedSec = (nowMs - startMs) / 1000;

      // Update open progression
      if (reducedMotion) {
        st.openValue = 1;
      } else if (st.texturesReady && (mode === 'hero' || st.inView)) {
        if (st.openStartMs === null) {
          st.openStartMs = nowMs + (mode === 'hero' ? 350 : 80);
        }
        if (nowMs >= st.openStartMs) {
          const duration = mode === 'hero' ? 1500 : 1400;
          const t = (nowMs - st.openStartMs) / duration;
          st.openValue = mode === 'hero' ? easeOutQuartOvershoot(t) : easeOutQuart(t);
        } else {
          st.openValue = 0;
        }
      }

      // Smooth pointer parallax & live radius
      st.pointerX += (st.targetPointerX - st.pointerX) * 0.1;
      st.pointerY += (st.targetPointerY - st.pointerY) * 0.1;
      const targetLiveR = st.liveActive && !reducedMotion ? 0.075 : 0;
      st.liveRadius += (targetLiveR - st.liveRadius) * 0.22;

      // Update cursor tears
      tearArray.fill(0);
      const activeTears: TearRecord[] = [];
      for (let i = 0; i < st.tears.length; i++) {
        const tear = st.tears[i];
        const age = (nowMs - tear.createdAt) / tear.duration;
        if (age < 1 && activeTears.length < MAX_TEARS) {
          const grow = smoothstep(0, 0.07, age);
          const shrink = 1 - smoothstep(0.07, 1.0, age);
          const radius = tear.maxRadius * grow * shrink;
          const idx = activeTears.length * 4;
          tearArray[idx] = tear.x;
          tearArray[idx + 1] = tear.y;
          tearArray[idx + 2] = radius;
          tearArray[idx + 3] = age;
          activeTears.push(tear);
        }
      }
      st.tears = activeTears;

      gl.viewport(0, 0, canvas.width, canvas.height);
      gl.useProgram(program);

      gl.bindBuffer(gl.ARRAY_BUFFER, quadBuffer);
      gl.enableVertexAttribArray(aPos);
      gl.vertexAttribPointer(aPos, 2, gl.FLOAT, false, 0, 0);

      gl.activeTexture(gl.TEXTURE0);
      gl.bindTexture(gl.TEXTURE_2D, slots.sky.tex);
      gl.uniform1i(uSky, 0);

      gl.activeTexture(gl.TEXTURE1);
      gl.bindTexture(gl.TEXTURE_2D, slots.under.tex);
      gl.uniform1i(uUnder, 1);

      gl.activeTexture(gl.TEXTURE2);
      gl.bindTexture(gl.TEXTURE_2D, slots.hand.tex);
      gl.uniform1i(uHand, 2);

      gl.uniform2f(uResolution, canvas.width, canvas.height);
      gl.uniform1f(uAspect, st.aspect);
      gl.uniform1f(uTime, reducedMotion ? 0 : elapsedSec);
      gl.uniform1f(uOpen, st.openValue);
      gl.uniform1f(uMode, mode === 'hero' ? 0 : 1);
      gl.uniform1f(uShowHand, showHand ? 1 : 0);
      gl.uniform2f(uPointer, st.pointerX, st.pointerY);
      gl.uniform3f(uLive, st.liveX, st.liveY, st.liveRadius);
      gl.uniform4fv(uTears, tearArray);
      gl.uniform1f(uSkyAspect, slots.sky.aspect);
      gl.uniform1f(uUnderAspect, slots.under.aspect);

      gl.drawArrays(gl.TRIANGLES, 0, 6);
    };

    const tick = (nowMs: number) => {
      if (disposed) return;
      rafId = 0;
      if (stateRef.current.inView) {
        renderFrame(nowMs);
        if (!reducedMotion) {
          rafId = requestAnimationFrame(tick);
        }
      }
    };

    const ensureLoop = () => {
      if (disposed) return;
      if (reducedMotion) {
        renderFrame(performance.now());
        return;
      }
      if (!rafId && stateRef.current.inView) {
        rafId = requestAnimationFrame(tick);
      }
    };

    const uploadTexture = (key: 'sky' | 'under' | 'hand', url: string) => {
      const img = new Image();
      img.crossOrigin = 'anonymous';
      img.onload = () => {
        if (disposed || !gl) return;
        const slot = slots[key];
        gl.bindTexture(gl.TEXTURE_2D, slot.tex);
        gl.pixelStorei(gl.UNPACK_FLIP_Y_WEBGL, 1);
        gl.pixelStorei(gl.UNPACK_PREMULTIPLY_ALPHA_WEBGL, 0);
        gl.texParameteri(gl.TEXTURE_2D, gl.TEXTURE_WRAP_S, gl.CLAMP_TO_EDGE);
        gl.texParameteri(gl.TEXTURE_2D, gl.TEXTURE_WRAP_T, gl.CLAMP_TO_EDGE);
        gl.texParameteri(gl.TEXTURE_2D, gl.TEXTURE_MIN_FILTER, gl.LINEAR);
        gl.texParameteri(gl.TEXTURE_2D, gl.TEXTURE_MAG_FILTER, gl.LINEAR);
        gl.texImage2D(gl.TEXTURE_2D, 0, gl.RGBA, gl.RGBA, gl.UNSIGNED_BYTE, img);
        slot.aspect = img.naturalWidth > 0 && img.naturalHeight > 0
          ? img.naturalWidth / img.naturalHeight
          : 16 / 9;
        slot.loaded = true;

        if (slots.sky.loaded && slots.under.loaded && slots.hand.loaded) {
          stateRef.current.texturesReady = true;
          setReady(true);
          ensureLoop();
        }
      };
      img.src = url;
    };

    syncSize();
    uploadTexture('sky', SKY_TEAR_ASSETS.skyFull);
    uploadTexture('under', mode === 'hero' ? SKY_TEAR_ASSETS.painting : SKY_TEAR_ASSETS.nightSky);
    if (mode === 'hero' && showHand) {
      uploadTexture('hand', SKY_TEAR_ASSETS.hand);
    }

    let resizeObserver: ResizeObserver | null = null;
    if (typeof ResizeObserver !== 'undefined') {
      resizeObserver = new ResizeObserver(() => {
        syncSize();
        if (reducedMotion) renderFrame(performance.now());
      });
      resizeObserver.observe(canvas);
    }

    let intersectionObserver: IntersectionObserver | null = null;
    if (typeof IntersectionObserver !== 'undefined') {
      intersectionObserver = new IntersectionObserver(
        (entries) => {
          const entry = entries[0];
          const visible = entry ? entry.isIntersecting : true;
          stateRef.current.inView = visible;
          if (visible) {
            ensureLoop();
          } else if (rafId) {
            cancelAnimationFrame(rafId);
            rafId = 0;
          }
        },
        { threshold: 0.01 },
      );
      intersectionObserver.observe(canvas);
    }

    ensureLoop();

    return () => {
      disposed = true;
      if (rafId) cancelAnimationFrame(rafId);
      resizeObserver?.disconnect();
      intersectionObserver?.disconnect();
      if (gl) {
        gl.deleteTexture(slots.sky.tex);
        gl.deleteTexture(slots.under.tex);
        gl.deleteTexture(slots.hand.tex);
        gl.deleteBuffer(quadBuffer);
        gl.deleteProgram(program);
      }
    };
  }, [mode, showHand]);

  const toAspectPoint = (clientX: number, clientY: number) => {
    const canvas = canvasRef.current;
    if (!canvas) return null;
    const rect = canvas.getBoundingClientRect();
    if (rect.width <= 0 || rect.height <= 0) return null;
    const nx = (clientX - rect.left) / rect.width;
    const ny = 1 - (clientY - rect.top) / rect.height;
    const aspect = rect.width / rect.height;
    return {
      px: (nx - 0.5) * aspect,
      py: ny - 0.5,
      ux: nx * 2 - 1,
      uy: ny * 2 - 1,
    };
  };

  const handlePointerMove = (e: React.PointerEvent<HTMLCanvasElement>) => {
    const pt = toAspectPoint(e.clientX, e.clientY);
    if (!pt) return;
    const st = stateRef.current;
    st.liveActive = true;
    st.liveX = pt.px;
    st.liveY = pt.py;
    st.targetPointerX = pt.ux;
    st.targetPointerY = pt.uy;

    if (!st.firstMoveSent) {
      st.firstMoveSent = true;
      onFirstMoveRef.current?.();
    }

    if (!st.hasTrailSeed) {
      st.hasTrailSeed = true;
      st.lastTrailX = pt.px;
      st.lastTrailY = pt.py;
      return;
    }

    const dx = pt.px - st.lastTrailX;
    const dy = pt.py - st.lastTrailY;
    const dist = Math.hypot(dx, dy);
    if (dist >= 0.055) {
      st.lastTrailX = pt.px;
      st.lastTrailY = pt.py;
      const maxRadius = 0.085 + Math.random() * 0.03;
      const duration = mode === 'hero' ? 2800 : 3600;
      const next = [...st.tears, { x: pt.px, y: pt.py, createdAt: performance.now(), duration, maxRadius }];
      if (next.length > MAX_TEARS) next.shift();
      st.tears = next;
    }
  };

  const handlePointerDown = (e: React.PointerEvent<HTMLCanvasElement>) => {
    const pt = toAspectPoint(e.clientX, e.clientY);
    if (!pt) return;
    const st = stateRef.current;
    st.liveActive = true;
    st.liveX = pt.px;
    st.liveY = pt.py;
    if (!st.firstMoveSent) {
      st.firstMoveSent = true;
      onFirstMoveRef.current?.();
    }
    const next = [
      ...st.tears,
      { x: pt.px, y: pt.py, createdAt: performance.now(), duration: 4200, maxRadius: 0.17 },
    ];
    if (next.length > MAX_TEARS) next.shift();
    st.tears = next;
  };

  const handlePointerLeave = () => {
    const st = stateRef.current;
    st.liveActive = false;
    st.hasTrailSeed = false;
    st.targetPointerX = 0;
    st.targetPointerY = 0;
  };

  return (
    <canvas
      ref={canvasRef}
      data-ready={ready ? 'true' : 'false'}
      onPointerMove={handlePointerMove}
      onPointerDown={handlePointerDown}
      onPointerLeave={handlePointerLeave}
      onPointerCancel={handlePointerLeave}
      className={className}
    />
  );
}
