// Part of fog_tiles.hlsli, inside a step of its march: the programs with lights have it after them, the others
// before the arithmetic of the atmosphere.
            // ---- burst 1: everything of the medium that depends on the point alone
            float3 vRay = volumeRay.SampleLevel(sVolume, froxel, 0.0f).xyz;
            float3 vMie = volumeMie.SampleLevel(sVolume, froxel, 0.0f).xyz;
            float3 vExt = volumeExt.SampleLevel(sVolume, froxel, 0.0f).xyz;
            float3 vScat = volumeScat.SampleLevel(sVolume, froxel, 0.0f).xyz;
            float3 vMulti = volumeMulti.SampleLevel(sVolume, froxel, 0.0f).xyz;
#if FOG_CLOUDS
            float fromCam = sqrt(dot3(pc, pc));
            float warpNear = saturate(mad(fromCam, M[164].x, M[164].y));
            float4 cov = 0.0f.xxxx;
            float2 warpC = 0.5f.xx;
            [branch] if (M[178].x > h01 && 0.0f < h01)
            {
                cov = coverage.SampleLevel(sCover, float3(mad(M[63].x, p.xy, 0.5f), h01), 0.0f);
                [branch] if (0.0f < warpNear)
                {
                    warpC = warpNoise.SampleLevel(sWarp, mad(M[164].z, p, M[126].xyz), 0.0f).xy;
                }
            }
#endif
            float warpAmount = M[123].w * saturate(mad(tp, M[164].x, M[164].y));
            float2 warpR = 0.5f.xx;
            bool inRegion = regionTop > p.z;
            [branch] if (inRegion && 0.0f < warpAmount)
            {
                warpR = warpNoise.SampleLevel(sWarp, mad(M[165].z, p, M[127].xyz), 0.0f).xy;
            }
#if FOG_SHEET
            // The cloud map, its noise and the height of its top.
            float2 mapXy = mad(p.xy, mapScale, mapBias);
            float mapRing = saturate(-4.0f * (max(abs(mapXy.x - 0.5f), abs(mapXy.y - 0.5f)) - 0.5f));
            float mapHere = 0.0f, mapNoise = 0.0f, mapTop = FLOAT_MAX;
            [branch] if (M[169].w != 0.0f)
            {
                float2 blown = mad(M[132].zw, saturate(1.0f - height * rcpBase), p.xy);
                mapHere = cloudMap.SampleLevel(sWarp, mad(blown, M[63].x, 0.5f), 0.0f).x;
                mapNoise = cellNoise.SampleLevel(sNoise, float3(0.002f * (M[133].xy + blown), 0.001f * (M[133].z + p.z)), 0.0f).x;
                [branch] if (M[171].x > 0.0f && 0.0f < mapRing)
                {
                    mapTop = cloudMapTop.SampleLevel(sShadow, mapXy, 0.0f).x;
                }
            }
#endif
