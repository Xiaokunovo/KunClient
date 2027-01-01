<script setup lang="ts">
import SectionHead from './SectionHead.vue';
import AnimatedContent from './vuebits/AnimatedContent.vue';

const FLOW = [
  { n: '01', title: '连接设备', desc: '自动检测 ADB / Fastboot / EDL 9008 与联发科 BROM 设备，认出芯片型号，驱动异常时给出明确指引。' },
  { n: '02', title: '读取分区表', desc: '逐 LUN 解析 GPT（MTK 支持读取设备 GPT），分区按组呈现，可搜索、可勾选 —— 只动你选中的那几个。' },
  { n: '03', title: '解析固件', desc: 'rawprogram / patch XML 与 MTK scatter 全量解析，分段镜像按原始扇区完整刷入。' },
  { n: '04', title: '刷写与复位', desc: '实时进度与速率反馈，完成后自动重启；全程日志可保存回溯，刷机记录自动上云。' },
];
</script>

<template>
  <section id="flow" class="sec sec-flow">
    <div class="wrap">
      <SectionHead
        index="03"
        kicker="使用流程"
        title="四步走完一次刷机"
        lede="每一步都可以停下来看日志、看进度，出了问题能回到上一步；不刷机时，工具箱里的常用工具也可以单独使用。"
      />

      <div class="flow-grid">
        <AnimatedContent
          v-for="(s, i) in FLOW"
          :key="s.n"
          class-name="flow-cell"
          :delay="0.07 * i"
          :distance="36"
          :duration="0.85"
          :blur="5"
          :threshold="0.08"
        >
          <article class="flow-item">
            <div class="flow-top">
              <span class="flow-node">{{ s.n }}</span>
              <span class="flow-line" aria-hidden="true"><i /></span>
            </div>
            <h3>{{ s.title }}</h3>
            <p>{{ s.desc }}</p>
          </article>
        </AnimatedContent>
      </div>
    </div>
  </section>
</template>
