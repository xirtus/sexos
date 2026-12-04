/* Build with nv-codec-headers n12.1.14.0:
 * cc -std=c11 -O2 -Wall -Wextra -Werror codec_caps.c -o codec_caps $(pkg-config --cflags ffnvcodec) -ldl
 */
#include <stdio.h>
#include <string.h>
#include <strings.h>

#define FFNV_LOG_FUNC(logctx, ...) ((void)(logctx), fprintf(stderr, __VA_ARGS__))
#define FFNV_DEBUG_LOG_FUNC(logctx, ...) ((void)(logctx))
#include <ffnvcodec/dynlink_loader.h>

static int decoder_caps(CuvidFunctions *api)
{
    const struct {
        const char *name;
        cudaVideoCodec codec;
    } formats[] = {
        {"h264", cudaVideoCodec_H264}, {"hevc", cudaVideoCodec_HEVC},
        {"vp9", cudaVideoCodec_VP9}, {"av1", cudaVideoCodec_AV1},
    };
    const cudaVideoChromaFormat chromas[] = {
        cudaVideoChromaFormat_420, cudaVideoChromaFormat_422, cudaVideoChromaFormat_444
    };
    int h264 = 0;
    for (size_t i = 0; i < sizeof(formats) / sizeof(*formats); i++) {
        for (size_t j = 0; j < sizeof(chromas) / sizeof(*chromas); j++) {
            for (unsigned depth = 0; depth <= 4; depth += 2) {
                CUVIDDECODECAPS caps = {
                    .eCodecType = formats[i].codec, .eChromaFormat = chromas[j],
                    .nBitDepthMinus8 = depth,
                };
                CUresult rc = api->cuvidGetDecoderCaps(&caps);
                printf("NVDEC codec=%s chroma_enum=%d depth=%u rc=%d supported=%u "
                       "engines=%u min=%ux%u max=%ux%u max_mb=%u output_mask=0x%04x\n",
                       formats[i].name, caps.eChromaFormat, depth + 8, rc,
                       caps.bIsSupported, caps.nNumNVDECs, caps.nMinWidth, caps.nMinHeight,
                       caps.nMaxWidth, caps.nMaxHeight, caps.nMaxMBCount, caps.nOutputFormatMask);
                if (i == 0 && j == 0 && depth == 0)
                    h264 = rc == CUDA_SUCCESS && caps.bIsSupported &&
                           caps.nMinWidth <= 320 && caps.nMinHeight <= 240 &&
                           caps.nMaxWidth >= 320 && caps.nMaxHeight >= 240;
            }
        }
    }
    return h264 ? 0 : 1;
}

static int encoder_caps(CUcontext context)
{
    NvencFunctions *loader = NULL;
    if (nvenc_load_functions(&loader, NULL))
        return 1;
    NV_ENCODE_API_FUNCTION_LIST api = { .version = NV_ENCODE_API_FUNCTION_LIST_VER };
    NV_ENC_OPEN_ENCODE_SESSION_EX_PARAMS open = {
        .version = NV_ENC_OPEN_ENCODE_SESSION_EX_PARAMS_VER, .deviceType = NV_ENC_DEVICE_TYPE_CUDA,
        .device = context, .apiVersion = NVENCAPI_VERSION,
    };
    int failed = 1;
    void *session = NULL;
    uint32_t max_api = 0;
    NVENCSTATUS rc = loader->NvEncodeAPIGetMaxSupportedVersion(&max_api);
    printf("NVENC max_api=0x%x rc=%d\n", max_api, rc);
    rc = loader->NvEncodeAPICreateInstance(&api);
    printf("NVENC create_api rc=%d\n", rc);
    if (rc != NV_ENC_SUCCESS)
        goto done;
    rc = api.nvEncOpenEncodeSessionEx(&open, &session);
    printf("NVENC open_session rc=%d\n", rc);
    if (rc != NV_ENC_SUCCESS)
        goto done;
    GUID codecs[32];
    uint32_t count = 0;
    rc = api.nvEncGetEncodeGUIDs(session, codecs, sizeof(codecs) / sizeof(*codecs), &count);
    printf("NVENC codec_count=%u list_rc=%d\n", count, rc);
    if (rc != NV_ENC_SUCCESS || count > sizeof(codecs) / sizeof(*codecs))
        goto done;
    for (uint32_t i = 0; i < count; i++) {
        const GUID *codec = &codecs[i];
        const char *name = "unknown";
        if (!memcmp(codec, &NV_ENC_CODEC_H264_GUID, sizeof(*codec)))
            name = "h264";
        else if (!memcmp(codec, &NV_ENC_CODEC_HEVC_GUID, sizeof(*codec)))
            name = "hevc";
        else if (!memcmp(codec, &NV_ENC_CODEC_AV1_GUID, sizeof(*codec)))
            name = "av1";
        const NV_ENC_CAPS keys[] = {
            NV_ENC_CAPS_WIDTH_MIN, NV_ENC_CAPS_HEIGHT_MIN,
            NV_ENC_CAPS_WIDTH_MAX, NV_ENC_CAPS_HEIGHT_MAX, NV_ENC_CAPS_SUPPORT_10BIT_ENCODE
        };
        const char *labels[] = {"min_w", "min_h", "max_w", "max_h", "10bit"};
        int value[sizeof(keys) / sizeof(*keys)] = {0};
        int all_ok = 1;
        for (size_t j = 0; j < sizeof(keys) / sizeof(*keys); j++) {
            NV_ENC_CAPS_PARAM param = {
                .version = NV_ENC_CAPS_PARAM_VER, .capsToQuery = keys[j],
            };
            rc = api.nvEncGetEncodeCaps(session, *codec, &param, &value[j]);
            all_ok &= rc == NV_ENC_SUCCESS;
            printf("NVENC codec=%s guid_prefix=%08x cap=%s rc=%d value=%d\n",
                   name, codec->Data1, labels[j], rc, value[j]);
        }
        if (!strcmp(name, "h264") && all_ok && value[0] <= 320 && value[1] <= 240 &&
            value[2] >= 320 && value[3] >= 240)
            failed = 0;
    }
done:
    if (session)
        api.nvEncDestroyEncoder(session);
    nvenc_free_functions(&loader);
    return failed;
}

int main(void)
{
    CudaFunctions *cuda = NULL;
    CuvidFunctions *cuvid = NULL;
    CUdevice device;
    CUcontext context = NULL;
    char bdf[32] = {0};
    int failed = 1;
    if (cuda_load_functions(&cuda, NULL) || !cuda->cuDeviceGetPCIBusId ||
        cuda->cuInit(0) != CUDA_SUCCESS || cuda->cuDeviceGet(&device, 0) != CUDA_SUCCESS ||
        cuda->cuDeviceGetPCIBusId(bdf, sizeof(bdf), device) != CUDA_SUCCESS ||
        strcasecmp(bdf, "0000:01:00.0") || cuda->cuCtxCreate(&context, 0, device) != CUDA_SUCCESS) {
        fprintf(stderr, "could not open CUDA ordinal 0 on x17 BDF, found '%s'\n", bdf);
        goto done;
    }
    printf("CUDA BDF=%s SDK=%u.%u\n", bdf, NVENCAPI_MAJOR_VERSION, NVENCAPI_MINOR_VERSION);
    int dec = 1;
    if (!cuvid_load_functions(&cuvid, NULL) && cuvid->cuvidGetDecoderCaps)
        dec = decoder_caps(cuvid);
    else
        fprintf(stderr, "could not resolve cuvidGetDecoderCaps\n");
    int enc = encoder_caps(context);
    failed = dec || enc;
done:
    cuvid_free_functions(&cuvid);
    if (context)
        cuda->cuCtxDestroy(context);
    cuda_free_functions(&cuda);
    return failed;
}
