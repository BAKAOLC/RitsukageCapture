// WGC supplies premultiplied, linear scRGB. Keep negative components until
// after the gamut transform. Each group covers 16x16 (P010) or 32x8 (RGB16).
Texture2D<float4> source : register(t0);
Texture2D<float4> overlay : register(t1);
RWTexture2D<uint> p010 : register(u0);
RWTexture2D<uint> rgba : register(u1);
RWTexture2D<uint2> rgb16 : register(u2);

cbuffer Frame : register(b0)
{
    uint2 origin;
    uint2 extent;
    uint2 visible;
    uint tone;
    float whiteScale;
};

float3 readPixel(uint2 pos)
{
    pos = min(pos, visible - 1);
    if (all(extent == visible))
        return source.Load(int3(origin + pos, 0)).rgb;

    // Use the same integer box boundaries as the SDR recorder. Clamp the
    // duplicated edge before scaling, so adjacent desktop pixels stay private.
    uint2 first = pos * extent / visible;
    uint2 last = max(first + 1, (pos + 1) * extent / visible);
    float3 sum = 0.0;
    [loop] for (uint y = first.y; y < last.y; ++y)
        [loop] for (uint x = first.x; x < last.x; ++x)
            sum += source.Load(int3(origin + uint2(x, y), 0)).rgb;
    uint2 count = last - first;
    return sum / (count.x * count.y);
}

uint preview(float3 rgb)
{
    rgb *= whiteScale;
    float low = min(min(rgb.r, rgb.g), rgb.b);
    if (low < 0.0)
    {
        float luma = max(0.0, dot(rgb, float3(.2126, .7152, .0722)));
        rgb = luma + (rgb - luma) * (luma / (luma - low));
    }
    float peak = max(max(rgb.r, rgb.g), rgb.b);
    if (tone == 1 && peak > .75)
        rgb *= (1.0 - .0625 / (peak - .5)) / peak;
    rgb = saturate(rgb);
    float3 srgb = rgb <= .0031308 ? 12.92 * rgb : 1.055 * pow(rgb, 1.0 / 2.4) - .055;
    uint3 bytes = uint3(saturate(srgb) * 255.0 + .5);
    return 0xff000000 | (bytes.b << 16) | (bytes.g << 8) | bytes.r;
}

float3 encodePq(uint2 pos, bool withOverlay)
{
    float3 rgb = readPixel(pos);
    if (withOverlay)
    {
        // The sRGB texture supplies linear RGB and straight coverage. Use
        // desktop SDR white, then derive both encoder outputs from this pixel.
        float4 layer = overlay.Load(int3(min(pos, visible - 1), 0));
        rgb = lerp(rgb, layer.rgb / whiteScale, layer.a);
    }
    if (tone != 0)
        rgba[pos] = preview(rgb);
    float3 rec2020 = mul(float3x3(
        .627404, .329283, .043313,
        .069097, .919540, .011362,
        .016391, .088013, .895595), rgb);
    // SMPTE ST 2084. A scRGB unit is 80 cd/m2 regardless of SDR white.
    float3 power = pow(saturate(rec2020 * (80.0 / 10000.0)), 2610.0 / 16384.0);
    return pow((3424.0 / 4096.0 + (2413.0 / 128.0) * power)
               / (1.0 + (2392.0 / 128.0) * power), 2523.0 / 32.0);
}

float3 encodePixel(uint2 pos, bool withOverlay)
{
    float3 pq = encodePq(pos, withOverlay);
    float y = dot(pq, float3(.2627, .6780, .0593));
    return float3(y, (pq.b - y) / 1.8814, (pq.r - y) / 1.4746);
}

// Each R32_UINT texel stores two little-endian P010 words.
uint packPair(float2 codes)
{
    uint2 pair = uint2(codes + .5);
    return (pair.x << 6) | (pair.y << 22);
}

void render(uint2 tid, bool withOverlay)
{
    uint2 pos = tid.xy * 2;
    if (any(pos >= visible))
        return;
    float3 a = encodePixel(pos, withOverlay);
    float3 b = encodePixel(pos + uint2(1, 0), withOverlay);
    float3 c = encodePixel(pos + uint2(0, 1), withOverlay);
    float3 d = encodePixel(pos + uint2(1, 1), withOverlay);
    p010[uint2(tid.x, pos.y)] = packPair(64.0 + 876.0 * float2(a.x, b.x));
    p010[uint2(tid.x, pos.y + 1)] = packPair(64.0 + 876.0 * float2(c.x, d.x));
    float2 uv = (a.yz + b.yz + c.yz + d.yz) * .25;
    uint height = (visible.y + 1) & ~1u;
    p010[uint2(tid.x, height + tid.y)] = packPair(512.0 + 896.0 * uv);
}

// Four adjacent RGB16 pixels fill three 64-bit texels in memory order.
// The final group writes only the needed texels. Its unused words are
// discarded at readback, so no scaling or edge duplication is needed.
uint3 fullRgb(uint2 pos, bool withOverlay)
{
    return uint3(saturate(encodePq(pos, withOverlay)) * 65535.0 + .5);
}

void renderRgb(uint2 tid, bool withOverlay)
{
    uint2 pos = uint2(tid.x * 4, tid.y);
    if (any(pos >= visible))
        return;
    uint remaining = visible.x - pos.x;
    uint3 a = fullRgb(pos, withOverlay);
    uint3 b = 0, c = 0, d = 0;
    if (remaining >= 2)
        b = fullRgb(pos + uint2(1, 0), withOverlay);
    if (remaining >= 3)
        c = fullRgb(pos + uint2(2, 0), withOverlay);
    if (remaining >= 4)
        d = fullRgb(pos + uint2(3, 0), withOverlay);
    uint x = tid.x * 3;
    rgb16[uint2(x, pos.y)] = uint2(a.r | (a.g << 16), a.b | (b.r << 16));
    if (remaining >= 2)
        rgb16[uint2(x + 1, pos.y)] = uint2(b.g | (b.b << 16), c.r | (c.g << 16));
    if (remaining >= 3)
        rgb16[uint2(x + 2, pos.y)] = uint2(c.b | (d.r << 16), d.g | (d.b << 16));
}

// Plain capture never samples a second texture.
[numthreads(8, 8, 1)]
void main(uint3 tid : SV_DispatchThreadID)
{
    render(tid.xy, false);
}

[numthreads(8, 8, 1)]
void composite(uint3 tid : SV_DispatchThreadID)
{
    render(tid.xy, true);
}

[numthreads(8, 8, 1)]
void animation(uint3 tid : SV_DispatchThreadID)
{
    renderRgb(tid.xy, false);
}

[numthreads(8, 8, 1)]
void animationComposite(uint3 tid : SV_DispatchThreadID)
{
    renderRgb(tid.xy, true);
}
